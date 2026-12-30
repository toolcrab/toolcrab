//! The dictation's commands: their specs, the answers of the reads (metadata only, except `get` and
//! a `list` with a `query`), the microphone-permission decision of a start and the reasons a call
//! failed. An agent finds dictations with `tags`, then `list` with filters, then reads one with
//! `get`. Agents never start a recording: `toggle` and `start` are [`CommandSpec::user_only`],
//! which the app refuses to agents. Every call that changes something runs on the feature's call
//! thread ([`crate::calls::Calls`]) and answers through `status --call`.

use std::time::Duration;

use serde_json::{Value, json};
use toolcrab_core::calendar::{civil_from_days, days_from_civil};
use toolcrab_core::{CommandSpec, Effect, LogArgs};
use toolcrab_platform::Permission;
use toolcrab_speech::languages::LANGUAGES;
use toolcrab_speech::models::MODELS;
use toolcrab_text_service::commands::{model_state_word, text_model_ids, text_model_status};
use toolcrab_ui::action_row::{ACTION_NO_MODEL, ACTION_UNKNOWN};
use toolcrab_ui::key;

#[cfg(test)]
use crate::service::ModelState;
use crate::service::actions::{self, ActionError};
use crate::service::builtin;
use crate::service::filter::{self, Filter};
use crate::service::voice;
use crate::service::{
    Action, CommandError, Dictation, EntryError, Error, MicProblem, ModelRefusal, NameError,
    OwnCommand, PhraseError, Refusal, Replacement, RewriterState, Snapshot, SpeakerProblem, Tag,
    UserPhrase,
};

pub const TOGGLE: &str = "dictation.toggle";
pub const START: &str = "dictation.start";
pub const STOP: &str = "dictation.stop";
pub const DISCARD: &str = "dictation.discard";
/// Pauses and resumes the dictation that records ([`crate::service::DictationHandle::pause`]).
pub const PAUSE: &str = "dictation.pause";
pub const RESUME: &str = "dictation.resume";
/// Closes the panel's line about the last quiet stop ([`crate::service::SavedNote`]).
pub const NOTE_CLOSE: &str = "dictation.note_close";
pub const STATUS: &str = "dictation.status";
pub const LIST: &str = "dictation.list";
pub const GET: &str = "dictation.get";
pub const COPY: &str = "dictation.copy";
pub const PASTE: &str = "dictation.paste";
pub const RETRY: &str = "dictation.retry";
pub const DELETE: &str = "dictation.delete";
pub const EDIT: &str = "dictation.edit";
pub const PLAY: &str = "dictation.play";
pub const PLAY_STOP: &str = "dictation.play_stop";
pub const MODEL_DOWNLOAD: &str = "dictation.model_download";
pub const MODEL_CANCEL: &str = "dictation.model_cancel";
pub const MODEL_DELETE: &str = "dictation.model_delete";
/// The text model's file ([`crate::service::text_model`]); it is chosen by the setting
/// `text.model`.
pub const TEXT_MODEL_DOWNLOAD: &str = "dictation.text_model_download";
pub const TEXT_MODEL_CANCEL: &str = "dictation.text_model_cancel";
pub const TEXT_MODEL_DELETE: &str = "dictation.text_model_delete";
pub const TAGS: &str = "dictation.tags";
pub const TAG_ADD: &str = "dictation.tag_add";
pub const TAG_REMOVE: &str = "dictation.tag_remove";
pub const TAG_RENAME: &str = "dictation.tag_rename";
pub const TAG_DELETE: &str = "dictation.tag_delete";
pub const REPLACEMENTS: &str = "dictation.replacements";
pub const REPLACEMENT_ADD: &str = "dictation.replacement_add";
pub const REPLACEMENT_REMOVE: &str = "dictation.replacement_remove";
pub const REPLACEMENT_BUILTIN: &str = "dictation.replacement_builtin";
pub const VOICE_PHRASES: &str = "dictation.voice_phrases";
pub const VOICE_PHRASE_ADD: &str = "dictation.voice_phrase_add";
pub const VOICE_PHRASE_REMOVE: &str = "dictation.voice_phrase_remove";
/// The user's own voice commands ([`OwnCommand`]).
pub const VOICE_COMMANDS: &str = "dictation.voice_commands";
pub const VOICE_COMMAND_ADD: &str = "dictation.voice_command_add";
pub const VOICE_COMMAND_UPDATE: &str = "dictation.voice_command_update";
pub const VOICE_COMMAND_REMOVE: &str = "dictation.voice_command_remove";
pub const DELETE_PROMPTS: &str = "dictation.delete_prompts";
pub const DISMISS_LANGUAGE_HINT: &str = "dictation.dismiss_language_hint";
/// The "say the phrase" capture ([`crate::service::DictationHandle::probe_start`]) without an
/// owner, so no field takes what it hears.
pub const PROBE_START: &str = "dictation.probe_start";
pub const PROBE_STOP: &str = "dictation.probe_stop";
pub const PROBE_CANCEL: &str = "dictation.probe_cancel";
/// The panel's buttons for the dictation in review ([`crate::service::Review`]).
pub const REVIEW_PASTE: &str = "dictation.review_paste";
pub const REVIEW_COPY: &str = "dictation.review_copy";
pub const REVIEW_CLOSE: &str = "dictation.review_close";
/// Stops the countdown of a previewed paste-and-send ([`crate::service::ReviewState::Sending`]).
pub const REVIEW_HOLD: &str = "dictation.review_hold";
/// Records more words into the text in review ([`crate::service::ReviewState::Continuing`]).
pub const REVIEW_CONTINUE: &str = "dictation.review_continue";
/// Text actions: a language model rewrites a dictation's text ([`crate::service::actions`]).
pub const ACTIONS: &str = "dictation.actions";
pub const ACTION_RUN: &str = "dictation.action_run";
pub const ACTION_CANCEL: &str = "dictation.action_cancel";
pub const UNDO: &str = "dictation.undo";
pub const ACTION_ADD: &str = "dictation.action_add";
pub const ACTION_UPDATE: &str = "dictation.action_update";
pub const ACTION_RESET: &str = "dictation.action_reset";
pub const ACTION_REMOVE: &str = "dictation.action_remove";

/// The UI texts of a refused text action change or run ([`action_refusal`], [`refusal_text`]).
pub const ACTION_EMPTY_NAME: &str = key!("dictation.action.empty_name");
pub const ACTION_NAME_TOO_LONG: &str = key!("dictation.action.name_too_long");
pub const ACTION_NAME_TAKEN: &str = key!("dictation.action.name_taken");
pub const ACTION_EMPTY_INSTRUCTION: &str = key!("dictation.action.empty_instruction");
pub const ACTION_INSTRUCTION_TOO_LONG: &str = key!("dictation.action.instruction_too_long");
pub const ACTION_TOO_MANY: &str = key!("dictation.action.too_many");
pub const ACTION_BUILTIN: &str = key!("dictation.action.builtin");
pub const ACTION_NOT_BUILTIN: &str = key!("dictation.action.not_builtin");
pub const ACTION_TOO_SMALL_MODEL: &str = key!("dictation.action.too_small_model");
pub const ACTION_RUNNING: &str = key!("dictation.action.running");
pub const ACTION_NOTHING_TO_UNDO: &str = key!("dictation.action.nothing_to_undo");

/// The UI texts of a refused tag name ([`NameError`]).
pub const TAG_EMPTY: &str = key!("dictation.tag.empty");
pub const TAG_TOO_LONG: &str = key!("dictation.tag.too_long");
pub const TAG_TAKEN: &str = key!("dictation.tag.taken");
pub const TAG_UNKNOWN: &str = key!("dictation.tag.unknown");

/// The UI texts of a refused replacement ([`EntryError`]).
pub const REPLACEMENT_EMPTY: &str = key!("dictation.replacement.empty");
pub const REPLACEMENT_HEARD_TOO_LONG: &str = key!("dictation.replacement.heard_too_long");
pub const REPLACEMENT_WRITTEN_TOO_LONG: &str = key!("dictation.replacement.written_too_long");
pub const REPLACEMENT_SAME: &str = key!("dictation.replacement.same");

/// The UI texts of a refused phrase of a voice command ([`PhraseError`]).
pub const VOICE_PHRASE_EMPTY: &str = key!("dictation.voice_phrase.empty");
pub const VOICE_PHRASE_TOO_LONG: &str = key!("dictation.voice_phrase.too_long");
pub const VOICE_PHRASE_TOO_SHORT: &str = key!("dictation.voice_phrase.too_short");
pub const VOICE_PHRASE_TAKEN: &str = key!("dictation.voice_phrase.taken");
pub const VOICE_PHRASE_TWICE: &str = key!("dictation.voice_phrase.twice");

/// The UI texts of a refused own voice command ([`CommandError`]).
pub const VOICE_COMMAND_EMPTY_NAME: &str = key!("dictation.voice_command.empty_name");
pub const VOICE_COMMAND_NAME_TOO_LONG: &str = key!("dictation.voice_command.name_too_long");
pub const VOICE_COMMAND_NO_PHRASE: &str = key!("dictation.voice_command.no_phrase");
pub const VOICE_COMMAND_EMPTY_TEXT: &str = key!("dictation.voice_command.empty_text");
pub const VOICE_COMMAND_TEXT_TOO_LONG: &str = key!("dictation.voice_command.text_too_long");
pub const VOICE_COMMAND_UNKNOWN: &str = key!("dictation.voice_command.unknown");

/// The UI text of a start refused while the system asks for microphone access.
pub const MIC_ASKED: &str = key!("dictation.refusal.mic_asked");
/// The UI text of a start refused while microphone access is off.
pub const MIC_BLOCKED: &str = key!("dictation.refusal.mic_blocked");

/// The UI texts of a refused change ([`refusal_text`]) or playback and of a failed output.
pub const EDIT_EMPTY: &str = key!("dictation.refusal.edit_empty");
pub const PLAY_RECORDING: &str = key!("dictation.refusal.play_recording");
pub const AUDIO_GONE: &str = key!("dictation.refusal.audio_gone");
pub const NO_OUTPUT: &str = key!("dictation.refusal.no_output");
pub const OUTPUT_FAILED: &str = key!("dictation.refusal.output_failed");
pub const DICTATION_GONE: &str = key!("dictation.refusal.gone");
pub const TEXT_LOCKED: &str = key!("dictation.refusal.text_locked");
pub const FAILED: &str = key!("dictation.refusal.failed");
pub const NO_PERMISSION: &str = key!("dictation.refusal.no_permission");
pub const DISK_FULL: &str = key!("dictation.refusal.disk_full");
pub const FILE_GONE: &str = key!("dictation.refusal.file_gone");
pub const NO_TEXT: &str = key!("dictation.refusal.no_text");
pub const NO_LANGUAGE: &str = key!("dictation.refusal.no_language");
pub const MODEL_CHOSEN: &str = key!("dictation.refusal.model_chosen");
pub const MODEL_DOWNLOADING: &str = key!("dictation.refusal.model_downloading");
pub const NEEDS_MODEL: &str = key!("dictation.section.needs_model");
pub const RECORDING_BUSY: &str = key!("settings.dictation.voice_phrase_busy");
pub const NOT_RUNNING: &str = key!("dictation.section.not_running");

/// What a start does about the microphone permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicAccess {
    /// Allowed, or this system asks for none.
    Go,
    /// Not answered yet: the system's prompt is shown and this start is refused.
    Ask,
    /// Refused by the user: only the system's settings change that.
    Blocked,
}

/// The decision for a start under `permission` ([`toolcrab_platform::microphone_gate`]).
pub fn mic_access(permission: Permission) -> MicAccess {
    match permission {
        Permission::NotNeeded | Permission::Granted => MicAccess::Go,
        Permission::Missing { can_request: true } => MicAccess::Ask,
        Permission::Missing { can_request: false } => MicAccess::Blocked,
    }
}

fn id_spec(name: &str, description: &str, effect: Effect) -> CommandSpec {
    CommandSpec {
        name: name.into(),
        description: description.into(),
        params: json!({
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "The dictation's id (see dictation.list)." },
            },
            "required": ["id"],
            "x-positional": ["id"],
        }),
        effect,
        rules: Default::default(),
    }
    .logs(LogArgs::All)
}

/// A spec whose string parameters `names` are all required and positional, in order.
fn words_spec(
    name: &str,
    description: &str,
    effect: Effect,
    names: &[(&str, &str)],
) -> CommandSpec {
    let properties: serde_json::Map<String, Value> = names
        .iter()
        .map(|(name, about)| {
            (
                name.to_string(),
                json!({ "type": "string", "description": about }),
            )
        })
        .collect();
    let order: Vec<&str> = names.iter().map(|(name, _)| *name).collect();
    CommandSpec {
        name: name.into(),
        description: description.into(),
        params: json!({
            "type": "object",
            "properties": properties,
            "required": order,
            "x-positional": order,
        }),
        effect,
        rules: Default::default(),
    }
    .logs(LogArgs::All)
}

const DICTATION_ID: (&str, &str) = ("id", "The dictation's id (see dictation.list).");
const TAG: (&str, &str) = ("tag", "A tag's name (any case) or id (see dictation.tags).");

fn list_spec() -> CommandSpec {
    let date = "An RFC 3339 date-time such as 2026-11-26T09:30:00+02:00, or YYYY-MM-DD for its \
                midnight UTC.";
    CommandSpec {
        name: LIST.into(),
        description: "List the dictations newest first, with their tag names and no text. \
                      Narrow it with the tags from dictation.tags, a time, the app or a query, \
                      then read one with dictation.get."
            .into(),
        params: json!({
            "type": "object",
            "properties": {
                "tag": {
                    "anyOf": [
                        { "type": "string" },
                        { "type": "array", "items": { "type": "string" } },
                    ],
                    "description": "A tag's name (any case) or id, or a list of them: only the \
                                    dictations that have all of them.",
                },
                "untagged": {
                    "type": "boolean",
                    "description": "Only the dictations without tags; not with `tag`.",
                },
                "since": {
                    "type": "string",
                    "description": format!("Started at or after this. {date}"),
                },
                "until": {
                    "type": "string",
                    "description": format!("Started before this. {date}"),
                },
                "app": {
                    "type": "string",
                    "description": "The id of the app that was in front at the start, any case.",
                },
                "query": {
                    "type": "string",
                    "description": "Words that must all be in the text or a tag name, any case. \
                                    Each row then has a snippet of the text, so it needs the \
                                    permission dictation.get needs.",
                },
                "limit": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "At most this many rows.",
                },
            },
        }),
        effect: Effect::ReadOnly,
        rules: Default::default(),
    }
    .reads_content_with("query")
}

fn model_ids() -> String {
    MODELS.iter().map(|m| m.id).collect::<Vec<_>>().join(", ")
}

fn text_model_download_spec() -> CommandSpec {
    CommandSpec {
        name: TEXT_MODEL_DOWNLOAD.into(),
        description: "Download the file of a text model, the one that rewrites dictated text. It \
                      resumes a stopped one; one text model downloads at a time, so another one's \
                      download stops (and resumes later)."
            .into(),
        params: json!({
            "type": "object",
            "properties": {
                "id": {
                    "type": "string",
                    "description": format!(
                        "The model's id: {}. Without it, the chosen one (setting \
                         text.model).",
                        text_model_ids()
                    ),
                },
            },
            "x-positional": ["id"],
        }),
        effect: Effect::Changes,
        rules: Default::default(),
    }
    .logs(LogArgs::All)
    .reaching_out()
}

fn builtin_spec() -> CommandSpec {
    CommandSpec {
        name: REPLACEMENT_BUILTIN.into(),
        description: "Switch built-in replacements on or off: one by `heard`, a name by \
                      `written`. The setting dictation.builtin_replacements switches them all."
            .into(),
        params: json!({
            "type": "object",
            "properties": {
                "heard": {
                    "type": "string",
                    "description": "The heard words of a built-in replacement (any case, see \
                                    builtin in dictation.replacements).",
                },
                "written": {
                    "type": "string",
                    "description": "Instead of heard: a built-in name (any case); every \
                                    replacement that writes it switches.",
                },
                "on": { "type": "boolean", "description": "True: it applies; false: it does not." },
            },
            "required": ["on"],
            "x-positional": ["heard", "on"],
        }),
        effect: Effect::Idempotent,
        rules: Default::default(),
    }
    .logs(LogArgs::All)
}

/// [`VOICE_COMMAND_ADD`] (no `id`) or [`VOICE_COMMAND_UPDATE`] (an `id`, the rest optional).
fn voice_command_spec(update: bool) -> CommandSpec {
    let endings: Vec<&str> = voice::Ending::ALL.iter().map(|e| e.key()).collect();
    let mut properties = json!({
        "name": {
            "type": "string",
            "description": "The command's name, at most 40 characters.",
        },
        "phrases": {
            "anyOf": [
                { "type": "string" },
                { "type": "array", "items": { "type": "string" } },
            ],
            "description": "What to say: a phrase or a list of them, each as in \
                            dictation.voice_phrase_add and none that says another command, \
                            built in or your own. An update replaces them all.",
        },
        "effect": {
            "type": "string",
            "enum": ["insert", "stop"],
            "description": "insert puts text in place of the phrase and the recording goes \
                            on; stop ends the recording as the stop phrase does.",
        },
        "text": {
            "type": "string",
            "description": "With insert: the text, at most 2000 characters; line breaks stay.",
        },
        "action": {
            "type": "string",
            "description": "With stop: a text action's id (see dictation.actions) run on the \
                            text after the automatic ones; none by default.",
        },
        "ending": {
            "type": "string",
            "enum": endings,
            "description": "With stop: what then happens to the text, instead of the setting \
                            dictation.after_stop; as_set by default.",
        },
    });
    let (name, description, effect, required, positional) = if update {
        properties["id"] = json!({ "type": "string", "description": "The command's id (see dictation.voice_commands)." });
        (
            VOICE_COMMAND_UPDATE,
            "Change a voice command of your own: its name, its phrases or its effect. An \
             effect given replaces the whole effect, its text, action and ending included.",
            Effect::Idempotent,
            json!(["id"]),
            json!(["id"]),
        )
    } else {
        (
            VOICE_COMMAND_ADD,
            "Add a voice command of your own that inserts a text or stops the recording. \
             It acts when one of its phrases ends a dictation's part while the setting \
             dictation.voice_commands is on; a stop may run a text action and choose the \
             ending.",
            Effect::Changes,
            json!(["name", "phrases", "effect"]),
            json!(["name"]),
        )
    };
    CommandSpec {
        name: name.into(),
        description: description.into(),
        params: json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "x-positional": positional,
        }),
        effect,
        rules: Default::default(),
    }
    .logs(LogArgs::Safe)
}

fn voice_phrase_spec(name: &str, description: &str, phrase: &str, effect: Effect) -> CommandSpec {
    let commands: Vec<&str> = voice::Command::ALL.iter().map(|c| c.key()).collect();
    CommandSpec {
        name: name.into(),
        description: description.into(),
        params: json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "enum": commands,
                    "description": "The voice command: stop ends the recording, new_line and \
                                    new_paragraph break the text, delete_last takes the last \
                                    part out, stop_and_paste ends it and pastes the text and \
                                    stop_and_send also sends it, whatever \
                                    dictation.after_stop says.",
                },
                "phrase": { "type": "string", "description": phrase },
            },
            "required": ["command", "phrase"],
            "x-positional": ["command", "phrase"],
        }),
        effect,
        rules: Default::default(),
    }
    .logs(LogArgs::All)
}

/// A review command of the panel: the id, the edited text and, for a paste, `send`. Only the
/// user runs it; the text stays out of logs.
fn review_spec(name: &str, description: &str, effect: Effect, send: bool) -> CommandSpec {
    let mut properties = json!({
        "id": { "type": "string", "description": DICTATION_ID.1 },
        "text": {
            "type": "string",
            "description": "The text as edited in the panel; saved as the dictation's edit when \
                            it differs.",
        },
    });
    if send {
        properties["send"] = json!({
            "type": "boolean",
            "description": "Also press Enter after the paste.",
        });
    }
    CommandSpec {
        name: name.into(),
        description: description.into(),
        params: json!({
            "type": "object",
            "properties": properties,
            "required": ["id"],
            "x-positional": ["id"],
        }),
        effect,
        rules: Default::default(),
    }
    .logs(LogArgs::Safe)
    .user_only()
}

fn review_continue_spec() -> CommandSpec {
    let mut spec = review_spec(
        REVIEW_CONTINUE,
        "Record more words into the dictation in review, or into a done one. With no review \
         open, its review opens and pastes into the app the dictation started in while that app \
         runs, else only copies. The words are added to its \
         recording and go into its text at the caret once transcribed. Stop and cancel work as for a new \
         recording; a cancel keeps the text as it was. The review stays open: nothing is \
         pasted by itself. Only the user runs it; agents never record.",
        Effect::Changes,
        false,
    );
    spec.params["properties"]["at"] = json!({
        "type": "integer",
        "minimum": 0,
        "description": "Where the new words go: a byte offset in text (UTF-8). Missing, past \
                        the end or inside a character: the end.",
    });
    spec
}

const ACTION: (&str, &str) = ("action", "A text action's id (see dictation.actions).");

fn action_run_spec() -> CommandSpec {
    CommandSpec {
        name: ACTION_RUN.into(),
        description: "Rewrite a dictation's text with text actions on the local text model. \
                      They run one after another, each on the result before; each result \
                      replaces the text and keeps the one before for dictation.undo. One runs at \
                      a time; only the user runs it."
            .into(),
        params: json!({
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": DICTATION_ID.1 },
                "actions": {
                    "anyOf": [
                        { "type": "string" },
                        { "type": "array", "items": { "type": "string" } },
                    ],
                    "description": "An action's id, or a list of them run in order (see \
                                    dictation.actions).",
                },
                "text": {
                    "type": "string",
                    "description": "The text as edited in the window; saved as the dictation's \
                                    edit first when it differs.",
                },
                "to": {
                    "type": "string",
                    "enum": LANGUAGES.iter().map(|language| language.code).collect::<Vec<_>>(),
                    "description": "The language code the translate action writes in this run; \
                                    without it the setting dictation.translate_to decides, and \
                                    a translation with no language to write is refused.",
                },
            },
            "required": ["id", "actions"],
            "x-positional": ["id"],
        }),
        effect: Effect::Changes,
        rules: Default::default(),
    }
    .logs(LogArgs::Safe)
    .user_only()
}

fn action_update_spec() -> CommandSpec {
    CommandSpec {
        name: ACTION_UPDATE.into(),
        description: "Rename a text action of yours or change the instruction of any action. A \
                      built-in one takes only an instruction. Only the user runs it."
            .into(),
        params: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "description": ACTION.1 },
                "name": { "type": "string", "description": ACTION_NAME },
                "instruction": { "type": "string", "description": ACTION_INSTRUCTION },
            },
            "required": ["action"],
            "x-positional": ["action"],
        }),
        effect: Effect::Idempotent,
        rules: Default::default(),
    }
    .logs(LogArgs::Safe)
    .user_only()
}

const ACTION_NAME: &str = "At most 40 characters; no other action's name, built-in ones included, \
                           in any case.";
const ACTION_INSTRUCTION: &str = "What the text model is told to do with the text, at most \
                                  4000 characters. {LANG} in it becomes the English name of the \
                                  dictation's main language.";

fn plain(name: &str, description: &str, effect: Effect) -> CommandSpec {
    CommandSpec::without_params(name, description, effect).logs(LogArgs::All)
}

/// Whether `command` is a dictation command whose declared parameters accept its arguments;
/// the error names the command and the refusal.
#[cfg(test)]
pub(crate) fn accepts(command: &toolcrab_core::Command) -> Result<(), String> {
    let spec = specs()
        .into_iter()
        .find(|spec| spec.name == command.name)
        .ok_or_else(|| format!("no command `{}`", command.name))?;
    toolcrab_core::validate_args(&spec, &command.args)
        .map_err(|refusal| format!("{} {}: {refusal}", command.name, command.args))
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        plain(
            TOGGLE,
            "Start a dictation, or stop the one that records. Only the user runs it; agents \
             never record.",
            Effect::Changes,
        )
        .user_only(),
        plain(
            START,
            "Start a dictation from the microphone. Only the user runs it; agents never record.",
            Effect::Changes,
        )
        .user_only(),
        CommandSpec {
            params: json!({
                "type": "object",
                "properties": {
                    "quiet": {
                        "type": "boolean",
                        "description": "Keep the text in the list only: nothing is pasted, \
                                        copied or sent, no review opens, no text action runs; \
                                        a new dictation with no words is deleted.",
                    },
                    "ending": {
                        "type": "string",
                        "enum": ["review", "paste", "paste_and_send"],
                        "description": "What then happens to the text, instead of the setting \
                                        dictation.after_stop; as set by default. Not with quiet. \
                                        Only the user stops with paste_and_send; an agent's \
                                        stop that the setting would send only pastes.",
                    },
                },
            }),
            ..plain(
                STOP,
                "Stop the dictation that records. It is transcribed once the speech model is \
                 there.",
                Effect::Changes,
            )
        }
        .user_only_with("ending", "paste_and_send"),
        plain(
            DISCARD,
            "Stop the dictation that records and delete it with its audio.",
            Effect::Destructive,
        ),
        plain(
            PAUSE,
            "Pause the dictation that records; the microphone stays on. Nothing is recorded until \
             it is resumed; stop and discard work while paused.",
            Effect::Idempotent,
        ),
        plain(
            RESUME,
            "Resume the paused dictation; the new words go into the same dictation. Only the \
             user runs it; agents never record.",
            Effect::Idempotent,
        )
        .user_only(),
        plain(
            NOTE_CLOSE,
            "Close the panel's note that a quietly stopped recording is kept. Only the user \
             runs it.",
            Effect::Idempotent,
        )
        .user_only(),
        CommandSpec {
            name: STATUS.into(),
            description: "Show the recording, the speech model and the microphone state. Never \
                          any dictation text. With --call, the answer of an earlier call."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "call": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "The number of a call that answered with `poll`.",
                    },
                },
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        list_spec(),
        CommandSpec {
            effect: Effect::ReadOnly,
            ..id_spec(GET, "Get the text of one dictation.", Effect::ReadOnly)
        }
        .reads_content(),
        id_spec(
            COPY,
            "Copy the text of a dictation to the clipboard.",
            Effect::Changes,
        )
        .reads_content(),
        id_spec(
            PASTE,
            "Paste the text of a dictation into the app in front. It is copied first.",
            Effect::Changes,
        )
        .reads_content(),
        CommandSpec {
            params: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "The dictation's id (see dictation.list); without it, every dictation that failed since Toolcrab started." },
                },
                "x-positional": ["id"],
            }),
            ..id_spec(
                RETRY,
                "Transcribe a failed dictation again from where it stopped. Once transcribed it \
                 is copied and pasted as after a stop; for an agent never sent.",
                Effect::Changes,
            )
        }
        .reads_content(),
        id_spec(
            DELETE,
            "Delete a dictation with its text and audio.",
            Effect::Destructive,
        ),
        words_spec(
            EDIT,
            "Replace the text of a transcribed dictation; copy, paste and search then use it. The \
             recognized text stays in its chunks. Spaces at both ends are cut; an empty text is \
             refused.",
            Effect::Idempotent,
            &[DICTATION_ID, ("text", "The new text, not empty.")],
        )
        .logs(LogArgs::Safe),
        CommandSpec {
            name: PLAY.into(),
            description: "Play the recording of a dictation aloud, stopping another playback. \
                          Refused while a dictation records."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": DICTATION_ID.1 },
                    "from_ms": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Where to start in the recording, before its end; 0 \
                                        when left out.",
                    },
                },
                "required": ["id"],
                "x-positional": ["id"],
            }),
            effect: Effect::Changes,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        plain(
            PLAY_STOP,
            "Stop the playback of a recording; nothing happens when none plays.",
            Effect::Idempotent,
        ),
        plain(
            MODEL_DOWNLOAD,
            "Download the chosen speech model and the speech detector. It resumes a stopped one.",
            Effect::Changes,
        )
        .reaching_out(),
        plain(
            MODEL_CANCEL,
            "Stop the download of the speech model; the next one resumes it.",
            Effect::Changes,
        ),
        words_spec(
            MODEL_DELETE,
            "Delete the downloaded file of a speech model other than the chosen one. It can be \
             downloaded again. Refused for the chosen model and one that downloads.",
            Effect::Destructive,
            &[(
                "id",
                &format!(
                    "The model's id, as dictation.status names the chosen one: {}.",
                    model_ids()
                ),
            )],
        ),
        text_model_download_spec(),
        plain(
            TEXT_MODEL_CANCEL,
            "Stop the download of a text model; the next one resumes it.",
            Effect::Changes,
        ),
        words_spec(
            TEXT_MODEL_DELETE,
            "Delete the downloaded file of a text model, the chosen one too. It is taken out of \
             memory first and can be downloaded again; refused while it downloads.",
            Effect::Destructive,
            &[(
                "id",
                &format!(
                    "The model's id, as dictation.status lists them: {}.",
                    text_model_ids()
                ),
            )],
        ),
        CommandSpec::without_params(
            TAGS,
            "List the tags with their ids and how many dictations have each, most used first. \
             Pass one to dictation.list as `tag` to find its dictations.",
            Effect::ReadOnly,
        ),
        words_spec(
            TAG_ADD,
            "Put a tag on a dictation; a name no tag has makes a new tag. Nothing changes when \
             the dictation has it already.",
            Effect::Idempotent,
            &[
                DICTATION_ID,
                (
                    "tag",
                    "A tag's name (any case) or a new name, at most 40 characters.",
                ),
            ],
        ),
        words_spec(
            TAG_REMOVE,
            "Take a tag off a dictation; the tag stays for the others.",
            Effect::Idempotent,
            &[DICTATION_ID, TAG],
        ),
        words_spec(
            TAG_RENAME,
            "Rename a tag; its id and its dictations stay. The built-in Prompt tag is refused.",
            Effect::Idempotent,
            &[
                TAG,
                (
                    "name",
                    "The new name, at most 40 characters; no other tag's name.",
                ),
            ],
        ),
        words_spec(
            TAG_DELETE,
            "Delete a tag and take it off every dictation; the dictations stay. The built-in \
             Prompt tag is refused.",
            Effect::Destructive,
            &[TAG],
        ),
        CommandSpec::without_params(
            REPLACEMENTS,
            "List the replacements of heard words, in order. Each turns its heard words into its \
             written text in every new dictation. `builtin` lists the built-in ones: `on` is the \
             setting dictation.builtin_replacements, each entry's `state` is on, off (see \
             dictation.replacement_builtin) or overridden (a replacement of the same heard \
             words wins).",
            Effect::ReadOnly,
        ),
        words_spec(
            REPLACEMENT_ADD,
            "Add a replacement of heard words with a written text. In every new dictation the \
             heard words, as whole words in any case, become the written text; saved dictations \
             stay. Heard words a replacement has already (any case) get the new pair.",
            Effect::Idempotent,
            &[
                (
                    "heard",
                    "The words as recognised, at most 60 characters; any case and spacing.",
                ),
                (
                    "written",
                    "What they become, at most 200 characters; empty removes them. Not the \
                     heard words as they are.",
                ),
            ],
        ),
        words_spec(
            REPLACEMENT_REMOVE,
            "Remove the replacement of some heard words; nothing changes when there is none.",
            Effect::Destructive,
            &[(
                "heard",
                "The heard words of a replacement (any case, see dictation.replacements).",
            )],
        ),
        builtin_spec(),
        CommandSpec::without_params(
            VOICE_PHRASES,
            "List your own phrases of the voice commands. They act beside the built-in \
             ones of every dictation language: said at the end of a dictation's part while the setting \
             dictation.voice_commands is on, a phrase does its command instead of being written.",
            Effect::ReadOnly,
        ),
        voice_phrase_spec(
            VOICE_PHRASE_ADD,
            "Add a phrase of your own for a voice command. Refused when it is one short word, \
             when it says another command already (built in, in any language, or your own) \
             and when the command has it already.",
            "The phrase, at most 60 characters: two words or more, or one word of at least \
             8 letters (2 signs in Chinese, Japanese, Korean, Thai, …). Case and punctuation \
             do not matter.",
            Effect::Idempotent,
        ),
        voice_phrase_spec(
            VOICE_PHRASE_REMOVE,
            "Remove a phrase of your own from a voice command. Nothing changes when the command \
             has no such phrase of yours; built-in phrases stay.",
            "A phrase of the command (any case, see dictation.voice_phrases).",
            Effect::Destructive,
        ),
        CommandSpec::without_params(
            VOICE_COMMANDS,
            "List your own voice commands with their phrases and effects. A stop whose text \
             action is gone (action_missing) only stops.",
            Effect::ReadOnly,
        ),
        voice_command_spec(false),
        voice_command_spec(true),
        words_spec(
            VOICE_COMMAND_REMOVE,
            "Delete a voice command of your own. Nothing changes when there is none.",
            Effect::Destructive,
            &[("id", "The command's id (see dictation.voice_commands).")],
        ),
        plain(
            DELETE_PROMPTS,
            "Delete every transcribed dictation tagged Prompt, with its text and audio. Prompt \
             is the built-in tag of dictations pasted into another app; answers how many.",
            Effect::Destructive,
        ),
        plain(
            DISMISS_LANGUAGE_HINT,
            "Clear the suggestion to add a language heard in a dictation. The suggestion is \
             language_hint of dictation.status; a later dictation may suggest one again, and \
             the setting dictation.language_hint turns suggestions off.",
            Effect::Idempotent,
        ),
        plain(
            PROBE_START,
            "Hear one phrase from the microphone, as a phrase field does. It is decoded once and \
             is never a dictation. Only the user runs it; agents never record.",
            Effect::Changes,
        )
        .user_only(),
        plain(
            PROBE_STOP,
            "Stop listening for the phrase; what was heard is decoded.",
            Effect::Changes,
        )
        .user_only(),
        plain(
            PROBE_CANCEL,
            "Drop the phrase being heard or its result.",
            Effect::Idempotent,
        )
        .user_only(),
        review_spec(
            REVIEW_PASTE,
            "Paste the dictation in review into the app it started in. With send, Enter follows; \
             only the user runs it.",
            Effect::Changes,
            true,
        ),
        review_spec(
            REVIEW_COPY,
            "Copy the dictation in review and end the review. Only the user runs it.",
            Effect::Changes,
            false,
        ),
        review_spec(
            REVIEW_CLOSE,
            "End the review without pasting; the dictation stays. Only the user runs it.",
            Effect::Changes,
            false,
        ),
        id_spec(
            REVIEW_HOLD,
            "Stop the countdown before a previewed text is pasted and sent. The review stays \
             open; only the user runs it.",
            Effect::Idempotent,
        )
        .user_only(),
        review_continue_spec(),
        CommandSpec::without_params(
            ACTIONS,
            "List the text actions with their instructions. The built-in ones come first \
             (`builtin`, `edited` when the user changed the instruction), then the user's. \
             `rewriter` is \
             ready or absent (no text model: actions cannot run); `running` is the action \
             at work, `failure` the last one that gave no text.",
            Effect::ReadOnly,
        ),
        action_run_spec(),
        plain(
            ACTION_CANCEL,
            "Cancel the text action at work and the rest of its chain. The text stays as before \
             it. Only the user runs it.",
            Effect::Idempotent,
        )
        .user_only(),
        id_spec(
            UNDO,
            "Undo a dictation's last text action, or an edit made after one. It steps back down \
             to the text before the first action. Only the user runs it.",
            Effect::Changes,
        )
        .user_only(),
        words_spec(
            ACTION_ADD,
            "Add a text action of your own, at most 20. Only the user runs it.",
            Effect::Changes,
            &[("name", ACTION_NAME), ("instruction", ACTION_INSTRUCTION)],
        )
        .logs(LogArgs::Safe)
        .user_only(),
        action_update_spec(),
        words_spec(
            ACTION_RESET,
            "Give a built-in text action its shipped instruction back. Only the user runs it.",
            Effect::Idempotent,
            &[ACTION],
        )
        .user_only(),
        words_spec(
            ACTION_REMOVE,
            "Delete a text action of yours; built-in ones stay. Only the user runs it.",
            Effect::Destructive,
            &[ACTION],
        )
        .user_only(),
    ]
}

/// The answer of a command whose call `number` runs on the call thread.
pub fn poll(number: u64) -> Value {
    json!({ "call": number, "poll": { "command": STATUS, "args": { "call": number } } })
}

fn word<T: serde::Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// One dictation without its text or its chunks' texts; `tags` names its tags.
pub fn describe(d: &Dictation, tags: &[Tag]) -> Value {
    let names: Vec<&str> = crate::service::tags::of(tags, d)
        .iter()
        .map(|tag| tag.name.as_str())
        .collect();
    json!({
        "id": d.id,
        "state": word(d.state),
        "started_at_ms": d.started_at,
        "duration_ms": d.duration_ms,
        "waiting": d.waiting.map(word),
        "recovered": d.recovered,
        "chunks": d.chunks.len(),
        "has_text": !d.text.trim().is_empty(),
        "model": d.model,
        "app": d.app.as_ref().map(ToString::to_string),
        "audio": word(d.audio),
        "error": d.error,
        "edited_at_ms": d.edited_at,
        "tags": names,
    })
}

/// Unix ms of `text`: an RFC 3339 date-time (a fraction of a second is cut to milliseconds) or
/// `YYYY-MM-DD`, taken as its midnight UTC.
pub fn moment(text: &str) -> Result<u64, String> {
    parse_moment(text).ok_or_else(|| {
        format!(
            "`{text}` is not a date: give YYYY-MM-DD or an RFC 3339 date-time such as \
             2026-11-26T09:30:00+02:00."
        )
    })
}

fn parse_moment(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = bytes.get(range)?;
        part.iter()
            .all(u8::is_ascii_digit)
            .then(|| part.iter().fold(0, |n, b| n * 10 + i64::from(b - b'0')))
    };
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let days = days_from_civil(year, month, day);
    if !(1..=12).contains(&month) || civil_from_days(days) != (year, month, day) {
        return None;
    }
    let mut ms = days * 86_400_000;
    if bytes.len() > 10 {
        if !matches!(bytes[10], b'T' | b't' | b' ')
            || bytes.get(13) != Some(&b':')
            || bytes.get(16) != Some(&b':')
        {
            return None;
        }
        let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        ms += ((hour * 60 + minute) * 60 + second) * 1000;
        let mut rest = &text[19..];
        if let Some(fraction) = rest.strip_prefix('.') {
            let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            let millis = format!("{:0<3}", &fraction[..digits.min(3)]);
            ms += millis.parse::<i64>().ok()?;
            rest = &fraction[digits..];
        }
        ms -= match rest {
            "Z" | "z" => 0,
            _ => {
                let sign = match rest.as_bytes().first()? {
                    b'+' => 1,
                    b'-' => -1,
                    _ => return None,
                };
                let zone = rest.as_bytes();
                let digits = |range: std::ops::Range<usize>| -> Option<i64> {
                    let part = zone.get(range)?;
                    part.iter()
                        .all(u8::is_ascii_digit)
                        .then(|| part.iter().fold(0, |n, b| n * 10 + i64::from(b - b'0')))
                };
                let (hours, minutes) = (digits(1..3)?, digits(4..6)?);
                if zone.len() != 6 || zone[3] != b':' || hours > 23 || minutes > 59 {
                    return None;
                }
                sign * (hours * 60 + minutes) * 60_000
            }
        };
    }
    u64::try_from(ms).ok()
}

fn tag_words(value: &Value) -> Result<Vec<String>, String> {
    let wrong = || "`tag` must be a tag's name or id, or a list of them.".to_string();
    match value {
        Value::Null => Ok(Vec::new()),
        Value::String(tag) => Ok(vec![tag.clone()]),
        Value::Array(tags) => tags
            .iter()
            .map(|tag| tag.as_str().map(str::to_string).ok_or_else(wrong))
            .collect(),
        _ => Err(wrong()),
    }
}

/// The [`Filter`] of [`list`]'s arguments.
pub fn filter_of(args: &Value) -> Result<Filter, String> {
    let text = |key: &str| args[key].as_str().map(str::to_string);
    let at = |key: &str| text(key).map(|text| moment(&text)).transpose();
    Ok(Filter {
        tags: tag_words(&args["tag"])?,
        untagged: args["untagged"].as_bool().unwrap_or(false),
        since: at("since")?,
        until: at("until")?,
        app: text("app"),
        query: text("query"),
        limit: args["limit"]
            .as_u64()
            .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX)),
    })
}

/// `list`: the dictations `args` ([`filter_of`]) let through, newest first. With a query each row
/// has a `snippet` of its text.
pub fn list(snapshot: &Snapshot, args: &Value) -> Result<Value, String> {
    let filter = filter_of(args)?;
    let tags: Vec<Tag> = snapshot.tags.iter().map(|u| u.tag.clone()).collect();
    let found = filter::filter(&snapshot.dictations, &tags, &filter).map_err(|e| reason(&e))?;
    let rows: Vec<Value> = found
        .into_iter()
        .map(|d| {
            let mut row = describe(d, &tags);
            if let Some(query) = &filter.query {
                row["snippet"] = json!(filter::snippet(&d.text, query));
            }
            row
        })
        .collect();
    Ok(json!({ "dictations": rows }))
}

/// The answer of a tag call that names `tag`.
pub fn tag_answer(tag: &Tag) -> Value {
    json!({ "id": tag.id, "name": tag.name })
}

/// `tags`: every tag with its id and use count, most used first.
pub fn tags(snapshot: &Snapshot) -> Value {
    let tags: Vec<Value> = snapshot
        .tags
        .iter()
        .map(|u| {
            let mut tag = tag_answer(&u.tag);
            tag["count"] = json!(u.count);
            tag["created_at_ms"] = json!(u.tag.created_at);
            tag["system"] = json!(u.tag.is_system());
            tag
        })
        .collect();
    json!({ "tags": tags })
}

/// The answer of a replacement call that names `entry`.
pub fn replacement_answer(entry: &Replacement) -> Value {
    json!({ "heard": entry.heard, "written": entry.written })
}

/// `replacements`: every replacement, in order, then the built-in ones with their state.
pub fn replacements(snapshot: &Snapshot) -> Value {
    let list: Vec<Value> = snapshot
        .replacements
        .iter()
        .map(replacement_answer)
        .collect();
    let builtin: Vec<Value> = builtin::states(&snapshot.replacements, &snapshot.builtin_off)
        .map(|(e, state)| {
            let mut entry = replacement_answer(e);
            entry["state"] = json!(match state {
                builtin::State::On => "on",
                builtin::State::Off => "off",
                builtin::State::Overridden => "overridden",
            });
            entry
        })
        .collect();
    json!({
        "replacements": list,
        "builtin": { "on": snapshot.builtin_on, "entries": builtin },
    })
}

/// The sentence for a refused replacement, in `locale`.
pub fn replacement_refusal(locale: &str, error: &EntryError) -> String {
    use crate::service::replacements::{MAX_HEARD_CHARS, MAX_WRITTEN_CHARS};
    let text = |key, args: &[(&str, &dyn std::fmt::Display)]| {
        toolcrab_ui::i18n::text_in(locale, key, args)
    };
    match error {
        EntryError::Empty => text(REPLACEMENT_EMPTY, &[]),
        EntryError::HeardTooLong => text(REPLACEMENT_HEARD_TOO_LONG, &[("max", &MAX_HEARD_CHARS)]),
        EntryError::WrittenTooLong => {
            text(REPLACEMENT_WRITTEN_TOO_LONG, &[("max", &MAX_WRITTEN_CHARS)])
        }
        EntryError::Same => text(REPLACEMENT_SAME, &[]),
    }
}

/// The answer of a text action call that names `action`, with its instruction.
pub fn action_answer(action: &Action) -> Value {
    json!({
        "id": action.id,
        "name": action.name,
        "instruction": action.instruction,
        "builtin": action.builtin,
        "edited": action.edited,
    })
}

/// `actions`: every text action, whether they can run, the one at work and the last failure.
pub fn actions(snapshot: &Snapshot) -> Value {
    let list: Vec<Value> = snapshot.actions.iter().map(action_answer).collect();
    let running = snapshot.action.as_ref().map(|r| {
        json!({
            "id": r.id,
            "action": r.action,
            "chain_left": r.chain_left,
            "cancelling": r.cancelling,
        })
    });
    let failure = snapshot
        .action_failure
        .as_ref()
        .map(|f| json!({ "id": f.id, "action": f.action, "reason": f.error.to_string() }));
    json!({
        "actions": list,
        "rewriter": match snapshot.rewriter {
            RewriterState::Absent => "absent",
            RewriterState::Ready => "ready",
        },
        "running": running,
        "failure": failure,
    })
}

/// The sentence for a refused change of the text actions, in `locale`. It names no action id;
/// [`reason`] does.
pub fn action_refusal(locale: &str, error: &ActionError) -> String {
    let text = |key, args: &[(&str, &dyn std::fmt::Display)]| {
        toolcrab_ui::i18n::text_in(locale, key, args)
    };
    match error {
        ActionError::EmptyName => text(ACTION_EMPTY_NAME, &[]),
        ActionError::NameTooLong => {
            text(ACTION_NAME_TOO_LONG, &[("max", &actions::MAX_NAME_CHARS)])
        }
        ActionError::NameTaken(name) => text(ACTION_NAME_TAKEN, &[("name", name)]),
        ActionError::EmptyInstruction => text(ACTION_EMPTY_INSTRUCTION, &[]),
        ActionError::InstructionTooLong => text(
            ACTION_INSTRUCTION_TOO_LONG,
            &[("max", &actions::MAX_INSTRUCTION_CHARS)],
        ),
        ActionError::TooMany => text(ACTION_TOO_MANY, &[("max", &actions::MAX_OWN)]),
        ActionError::Builtin => text(ACTION_BUILTIN, &[]),
        ActionError::NotBuiltin => text(ACTION_NOT_BUILTIN, &[]),
        ActionError::Unknown(_) => text(ACTION_UNKNOWN, &[]),
        ActionError::TooSmallModel(_) => text(ACTION_TOO_SMALL_MODEL, &[]),
    }
}

/// The answer of a voice phrase call that names `entry`.
pub fn voice_phrase_answer(entry: &UserPhrase) -> Value {
    json!({ "command": entry.command.key(), "phrase": entry.phrase })
}

/// `voice_phrases`: the user's phrases, in the order added.
pub fn voice_phrases(snapshot: &Snapshot) -> Value {
    let list: Vec<Value> = snapshot
        .voice_phrases
        .iter()
        .map(voice_phrase_answer)
        .collect();
    json!({ "phrases": list })
}

/// The answer of a voice command call that names `command`.
pub fn voice_command_answer(command: &OwnCommand) -> Value {
    json!({
        "id": command.id,
        "name": command.name,
        "phrases": command.phrases,
        "effect": word(&command.effect),
    })
}

/// `voice_commands`: the user's own voice commands, in the order added.
pub fn voice_commands(snapshot: &Snapshot) -> Value {
    let list: Vec<Value> = snapshot
        .voice_commands
        .iter()
        .map(|row| {
            let mut entry = voice_command_answer(&row.command);
            entry["action_missing"] = json!(row.action_missing);
            entry
        })
        .collect();
    json!({ "commands": list })
}

/// The effect the arguments `effect`, `text`, `action` and `ending` of a voice command call
/// give; `None` without `effect`.
pub fn voice_command_effect(args: &Value) -> Result<Option<voice::Effect>, String> {
    let word = |key: &str| args[key].as_str();
    let Some(kind) = word("effect") else {
        return match ["text", "action", "ending"]
            .iter()
            .find(|k| !args[**k].is_null())
        {
            Some(key) => Err(format!("`{key}` goes with `effect`.")),
            None => Ok(None),
        };
    };
    match kind {
        "insert" => Ok(Some(voice::Effect::Insert {
            text: word("text").unwrap_or_default().into(),
        })),
        "stop" => {
            let ending = match word("ending") {
                None => voice::Ending::AsSet,
                Some(key) => voice::Ending::from_key(key)
                    .ok_or_else(|| format!("No ending `{key}`; see {VOICE_COMMAND_ADD}."))?,
            };
            let action = word("action").map(str::to_string);
            Ok(Some(voice::Effect::Stop(voice::StopWith {
                action,
                ending,
            })))
        }
        other => Err(format!("No effect `{other}`: insert or stop.")),
    }
}

/// The name of voice command `command` as the settings page shows it, in `locale`.
pub fn voice_command_name(locale: &str, command: voice::Command) -> String {
    let key = match command {
        voice::Command::Stop => key!("settings.dictation.voice_stop"),
        voice::Command::NewLine => key!("settings.dictation.voice_new_line"),
        voice::Command::NewParagraph => key!("settings.dictation.voice_new_paragraph"),
        voice::Command::DeleteLast => key!("settings.dictation.voice_delete_last"),
        voice::Command::StopAndPaste => key!("settings.dictation.voice_stop_and_paste"),
        voice::Command::StopAndSend => key!("settings.dictation.voice_stop_and_send"),
    };
    toolcrab_ui::i18n::text_in(locale, key, &[])
}

/// The sentence for a refused phrase of a voice command, in `locale`.
pub fn voice_phrase_refusal(locale: &str, error: &PhraseError) -> String {
    let text = |key, args: &[(&str, &dyn std::fmt::Display)]| {
        toolcrab_ui::i18n::text_in(locale, key, args)
    };
    match error {
        PhraseError::Empty => text(VOICE_PHRASE_EMPTY, &[]),
        PhraseError::TooLong => text(VOICE_PHRASE_TOO_LONG, &[("max", &voice::MAX_PHRASE_CHARS)]),
        PhraseError::TooShort => text(VOICE_PHRASE_TOO_SHORT, &[]),
        PhraseError::Taken(other) => {
            let name = voice_command_name(locale, *other);
            text(VOICE_PHRASE_TAKEN, &[("command", &name)])
        }
        PhraseError::TakenByOwn(name) => text(VOICE_PHRASE_TAKEN, &[("command", name)]),
        PhraseError::Twice => text(VOICE_PHRASE_TWICE, &[]),
    }
}

/// The sentence for a refused own voice command, in `locale`. It names no command id;
/// [`reason`] does.
pub fn voice_command_refusal(locale: &str, error: &CommandError) -> String {
    let text = |key, args: &[(&str, &dyn std::fmt::Display)]| {
        toolcrab_ui::i18n::text_in(locale, key, args)
    };
    match error {
        CommandError::EmptyName => text(VOICE_COMMAND_EMPTY_NAME, &[]),
        CommandError::NameTooLong => text(
            VOICE_COMMAND_NAME_TOO_LONG,
            &[("max", &voice::MAX_NAME_CHARS)],
        ),
        CommandError::NoPhrase => text(VOICE_COMMAND_NO_PHRASE, &[]),
        CommandError::Phrase(phrase, error) => {
            format!("“{phrase}”: {}", voice_phrase_refusal(locale, error))
        }
        CommandError::EmptyText => text(VOICE_COMMAND_EMPTY_TEXT, &[]),
        CommandError::TextTooLong => text(
            VOICE_COMMAND_TEXT_TOO_LONG,
            &[("max", &voice::MAX_TEXT_CHARS)],
        ),
        CommandError::Unknown(_) => text(VOICE_COMMAND_UNKNOWN, &[]),
    }
}

/// The sentence for a refused tag name, in `locale`.
pub fn name_refusal(locale: &str, error: &NameError) -> String {
    let max = crate::service::tags::MAX_CHARS;
    match error {
        NameError::Empty => toolcrab_ui::i18n::text_in(locale, TAG_EMPTY, &[]),
        NameError::TooLong => toolcrab_ui::i18n::text_in(locale, TAG_TOO_LONG, &[("max", &max)]),
        NameError::Taken(name) => toolcrab_ui::i18n::text_in(locale, TAG_TAKEN, &[("name", name)]),
    }
}

/// The sentence for an output that is missing or failed ([`Snapshot::speaker`]), in `locale`.
pub fn speaker_text(locale: &str, problem: &SpeakerProblem) -> String {
    let key = match problem {
        SpeakerProblem::NoDevice => NO_OUTPUT,
        SpeakerProblem::Failed(_) => OUTPUT_FAILED,
    };
    toolcrab_ui::i18n::text_in(locale, key, &[])
}

/// The sentence for a microphone that does not give what it should, in `locale`.
pub fn mic_text(locale: &str, problem: &MicProblem) -> String {
    let key = match problem {
        MicProblem::Silent => key!("dictation.section.mic_silent"),
        MicProblem::NoDevice => key!("dictation.section.mic_no_device"),
        MicProblem::Failed(_) => key!("dictation.section.mic_failed"),
        MicProblem::DiskFull => key!("dictation.section.mic_disk_full"),
    };
    toolcrab_ui::i18n::text_in(locale, key, &[])
}

/// The sentence for a refused change, in `locale`: "not running" for [`Error::Stopped`] only. It
/// has no English in it: the [`reason`] of an error that it does not explain goes to the log, but
/// not that of an [`Error::Logged`], which is there already.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
pub fn refusal_text(locale: &str, error: &Error) -> String {
    let text = |key| toolcrab_ui::i18n::text_in(locale, key, &[]);
    let logged = |key| {
        log::warn!("a change was refused: {}", reason(error));
        text(key)
    };
    match error {
        Error::Stopped => text(NOT_RUNNING),
        Error::Refused(refusal) => match refusal {
            Refusal::EmptyText => text(EDIT_EMPTY),
            Refusal::NothingToUndo => text(ACTION_NOTHING_TO_UNDO),
            Refusal::Wrong { .. } => text(TEXT_LOCKED),
            Refusal::NoAudio => text(AUDIO_GONE),
            Refusal::AlreadyRecording => text(RECORDING_BUSY),
            Refusal::IdTaken | Refusal::Backwards { .. } | Refusal::BadChunk => logged(FAILED),
        },
        Error::Unknown(_) => text(DICTATION_GONE),
        Error::UnknownTag(_) => text(TAG_UNKNOWN),
        Error::TagName(error) => name_refusal(locale, error),
        Error::Replacement(error) => replacement_refusal(locale, error),
        Error::VoicePhrase(error) => voice_phrase_refusal(locale, error),
        Error::VoiceCommand(error) => voice_command_refusal(locale, error),
        Error::Action(error) => action_refusal(locale, error),
        Error::NoRewriter => text(ACTION_NO_MODEL),
        Error::ActionRunning => text(ACTION_RUNNING),
        Error::NoText => text(NO_TEXT),
        Error::NoTargetLanguage => text(NO_LANGUAGE),
        Error::Model(refusal) => match refusal {
            ModelRefusal::Chosen => text(MODEL_CHOSEN),
            ModelRefusal::Downloading => text(MODEL_DOWNLOADING),
            ModelRefusal::Unknown(_) => logged(FAILED),
        },
        Error::Mic(problem) => mic_text(locale, problem),
        Error::Speaker(problem) => speaker_text(locale, problem),
        Error::Busy => text(RECORDING_BUSY),
        Error::NoModel => text(NEEDS_MODEL),
        Error::Failed(fault) => logged(fault.cause.text()),
        Error::Logged(fault) => text(fault.cause.text()),
        Error::NotRecording
        | Error::SystemTag
        | Error::UntaggedWithTags
        | Error::UnknownBuiltin(_)
        | Error::HeardAndWritten
        | Error::PastEnd { .. }
        | Error::NoReview(_)
        | Error::Pasting
        | Error::Continuing
        | Error::Sending
        | Error::NoActionGiven
        | Error::TextOff => logged(FAILED),
    }
}

fn mic_word(problem: &MicProblem) -> Value {
    match problem {
        MicProblem::Silent => json!({ "problem": "silent" }),
        MicProblem::NoDevice => json!({ "problem": "no_device" }),
        MicProblem::Failed(why) => json!({ "problem": "failed", "reason": why }),
        MicProblem::DiskFull => json!({ "problem": "disk_full" }),
    }
}

/// `status`: what records for how long (`elapsed`, without the pauses), whether and how long it
/// is paused (`paused_for`), the speech and the text model, the microphone and how many
/// dictations.
pub fn status(
    snapshot: &Snapshot,
    elapsed: Option<Duration>,
    paused_for: Option<Duration>,
) -> Value {
    let mut model = model_state_word(&snapshot.model);
    model["id"] = json!(snapshot.model_id);
    json!({
        "recording": snapshot.recording,
        "recording_seconds": elapsed.map(|elapsed| elapsed.as_secs()),
        "paused": paused_for.is_some(),
        "paused_seconds": paused_for.map(|paused| paused.as_secs()),
        "model": model,
        "text_model": text_model_status(&snapshot.text_model),
        "microphone": snapshot.mic.as_ref().map(mic_word),
        "dictations": snapshot.dictations.len(),
        "loaded": snapshot.loaded,
        "language_hint": snapshot.language_hint.as_ref().map(|lang| &lang.0),
    })
}

/// `get`: the text of dictation `id`.
pub fn text(snapshot: &Snapshot, id: &str) -> Result<Value, String> {
    let d = snapshot
        .dictations
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| reason(&Error::Unknown(id.into())))?;
    Ok(json!({ "id": d.id, "state": word(d.state), "text": d.text }))
}

fn text_en(key: &str) -> String {
    toolcrab_ui::i18n::text_in("en", key, &[])
}

/// Why a call changed nothing, for the CLI and agents.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
pub fn reason(error: &Error) -> String {
    match error {
        Error::Refused(Refusal::AlreadyRecording) => {
            "A dictation is already recording; stop it first.".into()
        }
        Error::Refused(Refusal::NothingToUndo) => text_en(ACTION_NOTHING_TO_UNDO),
        Error::Refused(refusal) => format!("Refused: {refusal}."),
        Error::NotRecording => "No dictation is recording.".into(),
        Error::Unknown(id) => format!("No dictation `{id}`; see dictation.list for the ids."),
        Error::UnknownTag(tag) => format!("No tag `{tag}`; see dictation.tags for the tags."),
        Error::TagName(error) => name_refusal("en", error),
        Error::SystemTag => "The Prompt tag is built in; it cannot be renamed or deleted.".into(),
        Error::UntaggedWithTags => "Give `untagged` or `tag`, not both.".into(),
        Error::HeardAndWritten => "Give `heard` or `written`, not both.".into(),
        Error::Replacement(error) => replacement_refusal("en", error),
        Error::VoicePhrase(error) => voice_phrase_refusal("en", error),
        Error::VoiceCommand(CommandError::Unknown(id)) => {
            format!("No voice command `{id}`; see {VOICE_COMMANDS} for them.")
        }
        Error::VoiceCommand(error) => voice_command_refusal("en", error),
        Error::UnknownBuiltin(heard) => {
            format!("No built-in replacement of `{heard}`; see builtin in {REPLACEMENTS} for them.")
        }
        Error::Model(ModelRefusal::Unknown(id)) => {
            format!("No speech model `{id}`; the ids are {}.", model_ids())
        }
        Error::Model(ModelRefusal::Chosen) => {
            "That is the chosen speech model; choose another one first.".into()
        }
        Error::Model(ModelRefusal::Downloading) => {
            "That model is downloading; cancel the download first.".into()
        }
        Error::NoText => "The dictation has no text (yet).".into(),
        Error::Mic(MicProblem::NoDevice) => {
            "No microphone: connect one or choose an input device in the system's sound \
             settings."
                .into()
        }
        Error::Mic(MicProblem::Failed(why)) => format!("The microphone failed: {why}."),
        Error::Mic(problem) => format!("The microphone: {problem:?}."),
        Error::Speaker(SpeakerProblem::NoDevice) => {
            "No audio output: connect speakers or headphones, or choose an output device in the \
             system's sound settings."
                .into()
        }
        Error::Speaker(SpeakerProblem::Failed(why)) => format!("The audio output failed: {why}."),
        Error::PastEnd { duration_ms } => {
            format!("The recording is only {duration_ms} ms long; start before its end.")
        }
        Error::Failed(fault) | Error::Logged(fault) => fault.reason.clone(),
        Error::Busy => {
            "A dictation or another phrase check is under way; try again after it.".into()
        }
        Error::NoModel => "The speech model is not there; download it first.".into(),
        Error::NoReview(id) => format!("Dictation `{id}` is not in review."),
        Error::Pasting => "The text is being pasted; wait for it or close the review.".into(),
        Error::Continuing => {
            "More words are being recorded into this text; stop or cancel that first.".into()
        }
        Error::Sending => "The text is about to be sent; hold it first.".into(),
        Error::Action(ActionError::Unknown(id)) => {
            format!("No text action `{id}`; see {ACTIONS} for the ids.")
        }
        Error::Action(ActionError::TooSmallModel(id)) => format!(
            "The chosen text model is too small for the text action `{id}`; choose a larger one \
             in the setting text.model."
        ),
        Error::Action(error) => action_refusal("en", error),
        Error::NoActionGiven => format!("Give the id of at least one action; see {ACTIONS}."),
        Error::NoTargetLanguage => "No language to translate into: pass `to`, or set a language \
                                    in Settings → Dictation → Translate into."
            .into(),
        Error::ActionRunning => text_en(ACTION_RUNNING),
        Error::NoRewriter => text_en(ACTION_NO_MODEL),
        Error::Stopped => "Dictation is not running; turn the module on in Settings.".into(),
        Error::TextOff => "The Text module is off; turn it on in Settings → Modules.".into(),
    }
}

/// Why a start failed: a microphone that did not open or stays silent while `permission` reads
/// blocked says the blocked microphone; anything else says [`reason`].
pub fn start_reason(error: &Error, permission: Permission) -> String {
    match error {
        Error::Mic(MicProblem::Failed(_) | MicProblem::Silent)
            if mic_access(permission) == MicAccess::Blocked =>
        {
            mic_refusal(MicAccess::Blocked).unwrap_or_default()
        }
        _ => reason(error),
    }
}

/// The refusal of a start for `access`, in English for the CLI; `None` for [`MicAccess::Go`].
pub fn mic_refusal(access: MicAccess) -> Option<String> {
    let key = match access {
        MicAccess::Go => return None,
        MicAccess::Ask => MIC_ASKED,
        MicAccess::Blocked => MIC_BLOCKED,
    };
    Some(toolcrab_ui::i18n::text_in("en", key, &[]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::testing::{Rig, rig, saved, settings, wait_for};
    use crate::service::text_model::{TEXT_MODELS, text_model};
    use crate::service::{
        Audio, Chunk, DictationHandle, Keep, ModelKind, RewriteError, State, TextModelState,
        TextModels,
    };
    use crate::service::{Cause, Failure, Fault};
    use toolcrab_speech::LangCode;

    fn spec(name: &str) -> CommandSpec {
        specs().into_iter().find(|spec| spec.name == name).unwrap()
    }

    #[test]
    fn the_command_table_names_effects_and_agent_rules() {
        let table: Vec<(String, Effect, bool, bool, bool)> = specs()
            .into_iter()
            .map(|spec| {
                (
                    spec.name.clone(),
                    spec.effect,
                    spec.rules.user_only,
                    spec.rules.reads_content,
                    spec.open_world(),
                )
            })
            .collect();
        let want = [
            (TOGGLE, Effect::Changes, true, false, false),
            (START, Effect::Changes, true, false, false),
            (STOP, Effect::Changes, false, false, false),
            (DISCARD, Effect::Destructive, false, false, false),
            (PAUSE, Effect::Idempotent, false, false, false),
            (RESUME, Effect::Idempotent, true, false, false),
            (NOTE_CLOSE, Effect::Idempotent, true, false, false),
            (STATUS, Effect::ReadOnly, false, false, false),
            (LIST, Effect::ReadOnly, false, false, false),
            (GET, Effect::ReadOnly, false, true, false),
            (COPY, Effect::Changes, false, true, false),
            (PASTE, Effect::Changes, false, true, false),
            (RETRY, Effect::Changes, false, true, false),
            (DELETE, Effect::Destructive, false, false, false),
            (EDIT, Effect::Idempotent, false, false, false),
            (PLAY, Effect::Changes, false, false, false),
            (PLAY_STOP, Effect::Idempotent, false, false, false),
            (MODEL_DOWNLOAD, Effect::Changes, false, false, true),
            (MODEL_CANCEL, Effect::Changes, false, false, false),
            (MODEL_DELETE, Effect::Destructive, false, false, false),
            (TEXT_MODEL_DOWNLOAD, Effect::Changes, false, false, true),
            (TEXT_MODEL_CANCEL, Effect::Changes, false, false, false),
            (TEXT_MODEL_DELETE, Effect::Destructive, false, false, false),
            (TAGS, Effect::ReadOnly, false, false, false),
            (TAG_ADD, Effect::Idempotent, false, false, false),
            (TAG_REMOVE, Effect::Idempotent, false, false, false),
            (TAG_RENAME, Effect::Idempotent, false, false, false),
            (TAG_DELETE, Effect::Destructive, false, false, false),
            (REPLACEMENTS, Effect::ReadOnly, false, false, false),
            (REPLACEMENT_ADD, Effect::Idempotent, false, false, false),
            (REPLACEMENT_REMOVE, Effect::Destructive, false, false, false),
            (REPLACEMENT_BUILTIN, Effect::Idempotent, false, false, false),
            (VOICE_PHRASES, Effect::ReadOnly, false, false, false),
            (VOICE_PHRASE_ADD, Effect::Idempotent, false, false, false),
            (
                VOICE_PHRASE_REMOVE,
                Effect::Destructive,
                false,
                false,
                false,
            ),
            (VOICE_COMMANDS, Effect::ReadOnly, false, false, false),
            (VOICE_COMMAND_ADD, Effect::Changes, false, false, false),
            (
                VOICE_COMMAND_UPDATE,
                Effect::Idempotent,
                false,
                false,
                false,
            ),
            (
                VOICE_COMMAND_REMOVE,
                Effect::Destructive,
                false,
                false,
                false,
            ),
            (DELETE_PROMPTS, Effect::Destructive, false, false, false),
            (
                DISMISS_LANGUAGE_HINT,
                Effect::Idempotent,
                false,
                false,
                false,
            ),
            (PROBE_START, Effect::Changes, true, false, false),
            (PROBE_STOP, Effect::Changes, true, false, false),
            (PROBE_CANCEL, Effect::Idempotent, true, false, false),
            (REVIEW_PASTE, Effect::Changes, true, false, false),
            (REVIEW_COPY, Effect::Changes, true, false, false),
            (REVIEW_CLOSE, Effect::Changes, true, false, false),
            (REVIEW_HOLD, Effect::Idempotent, true, false, false),
            (REVIEW_CONTINUE, Effect::Changes, true, false, false),
            (ACTIONS, Effect::ReadOnly, false, false, false),
            (ACTION_RUN, Effect::Changes, true, false, false),
            (ACTION_CANCEL, Effect::Idempotent, true, false, false),
            (UNDO, Effect::Changes, true, false, false),
            (ACTION_ADD, Effect::Changes, true, false, false),
            (ACTION_UPDATE, Effect::Idempotent, true, false, false),
            (ACTION_RESET, Effect::Idempotent, true, false, false),
            (ACTION_REMOVE, Effect::Destructive, true, false, false),
        ]
        .map(|(name, effect, user, reads, open)| (name.to_string(), effect, user, reads, open));
        assert_eq!(table, want);
        for spec in specs() {
            assert!(spec.name.starts_with("dictation."), "{}", spec.name);
            assert!(spec.rules.gates.is_empty(), "{}", spec.name);
            let private = [
                EDIT,
                REVIEW_PASTE,
                REVIEW_COPY,
                REVIEW_CLOSE,
                REVIEW_CONTINUE,
                ACTION_RUN,
                ACTION_ADD,
                ACTION_UPDATE,
                VOICE_COMMAND_ADD,
                VOICE_COMMAND_UPDATE,
            ];
            if private.contains(&spec.name.as_str()) {
                assert_eq!(
                    spec.rules.log,
                    Some(LogArgs::Safe),
                    "the text stays out of logs"
                );
            } else if spec.effect != Effect::ReadOnly {
                assert_eq!(spec.rules.log, Some(LogArgs::All), "{}", spec.name);
            }
        }
    }

    #[test]
    fn agents_are_never_offered_a_start_or_a_probe_but_every_other_command() {
        let settings = toolcrab_core::Settings::default();
        let offered: Vec<String> = specs()
            .into_iter()
            .filter(|spec| spec.offered_to_agents(&settings))
            .map(|spec| spec.name)
            .collect();
        let user = [
            TOGGLE,
            START,
            RESUME,
            NOTE_CLOSE,
            PROBE_START,
            PROBE_STOP,
            PROBE_CANCEL,
            REVIEW_PASTE,
            REVIEW_COPY,
            REVIEW_CLOSE,
            REVIEW_HOLD,
            REVIEW_CONTINUE,
            ACTION_RUN,
            ACTION_CANCEL,
            UNDO,
            ACTION_ADD,
            ACTION_UPDATE,
            ACTION_RESET,
            ACTION_REMOVE,
        ];
        assert!(!offered.iter().any(|name| user.contains(&name.as_str())));
        assert_eq!(offered.len(), specs().len() - user.len());
        assert!(
            offered.iter().any(|name| name == PAUSE),
            "a pause only stops writing"
        );
    }

    #[test]
    fn a_refused_own_voice_command_says_why_in_the_locale() {
        let en = |e: &CommandError| voice_command_refusal("en", e);
        assert_eq!(
            en(&CommandError::EmptyName),
            "A voice command needs a name."
        );
        assert!(en(&CommandError::NameTooLong).contains("40"));
        assert!(en(&CommandError::TextTooLong).contains("2000"));
        let taken = CommandError::Phrase(
            "New line".into(),
            PhraseError::Taken(voice::Command::NewLine),
        );
        assert_eq!(
            en(&taken),
            "“New line”: This phrase already does “New line”."
        );
        let own = CommandError::Phrase("x y".into(), PhraseError::TakenByOwn("Sig".into()));
        assert_eq!(en(&own), "“x y”: This phrase already does “Sig”.");
        for error in [
            CommandError::EmptyName,
            CommandError::NameTooLong,
            CommandError::NoPhrase,
            CommandError::EmptyText,
            CommandError::TextTooLong,
        ] {
            assert_ne!(en(&error), voice_command_refusal("uk", &error), "{error:?}");
            assert!(!en(&error).contains("%{"), "{error:?}");
        }
        assert_eq!(
            reason(&Error::VoiceCommand(CommandError::NoPhrase)),
            en(&CommandError::NoPhrase)
        );
    }

    #[test]
    fn the_text_actions_answer_lists_every_action_and_what_runs() {
        use crate::service::{ActionFailure, Running, SavedActions};
        let mut snapshot = Snapshot {
            actions: actions::list(&SavedActions::default()),
            ..Snapshot::default()
        };
        let answer = actions(&snapshot);
        assert_eq!(answer["rewriter"], "absent");
        assert_eq!(answer["running"], Value::Null);
        assert_eq!(answer["actions"].as_array().unwrap().len(), 4);
        assert_eq!(answer["actions"][0]["id"], actions::CLEAN_UP);
        assert_eq!(answer["actions"][0]["builtin"], true);
        assert!(
            answer["actions"][0]["instruction"]
                .as_str()
                .unwrap()
                .contains("{LANG}")
        );
        snapshot.rewriter = RewriterState::Ready;
        snapshot.action = Some(Running {
            id: "d".into(),
            action: actions::SUMMARIZE.into(),
            partial: "the secret words".into(),
            chain_left: 1,
            cancelling: false,
        });
        snapshot.action_failure = Some(ActionFailure {
            id: "d".into(),
            action: actions::CLEAN_UP.into(),
            error: RewriteError::TooLong,
        });
        let answer = actions(&snapshot);
        assert_eq!(answer["rewriter"], "ready");
        assert_eq!(answer["running"]["chain_left"], 1);
        assert!(
            !answer.to_string().contains("the secret words"),
            "no dictation text"
        );
        assert_eq!(
            answer["failure"]["reason"],
            "the text is too long for the text model"
        );
    }

    #[test]
    fn every_text_action_refusal_has_its_sentence() {
        let says = |error: ActionError| action_refusal("en", &error);
        assert_eq!(says(ActionError::EmptyName), "An action needs a name.");
        assert_eq!(
            says(ActionError::NameTooLong),
            "An action name has at most 40 characters."
        );
        assert_eq!(
            says(ActionError::NameTaken("Clean up".into())),
            "An action “Clean up” exists already."
        );
        assert_eq!(
            says(ActionError::InstructionTooLong),
            "An instruction has at most 4000 characters."
        );
        assert_eq!(
            says(ActionError::TooMany),
            "You can have at most 20 actions of your own."
        );
        let ui = |error: Error| refusal_text("uk", &error);
        assert_eq!(
            ui(Error::NoRewriter),
            toolcrab_ui::i18n::text_in("uk", ACTION_NO_MODEL, &[])
        );
        assert_eq!(
            ui(Error::Refused(Refusal::NothingToUndo)),
            "Немає що скасовувати."
        );
        assert_eq!(
            ui(Error::Action(ActionError::Builtin)),
            "Вбудовану дію не можна перейменувати чи видалити."
        );
        assert_eq!(
            reason(&Error::Refused(Refusal::NothingToUndo)),
            "There is nothing to undo."
        );
        assert_eq!(
            reason(&Error::NoTargetLanguage),
            "No language to translate into: pass `to`, or set a language in Settings → \
             Dictation → Translate into."
        );
        assert_eq!(
            reason(&Error::ActionRunning),
            "A text action is running; wait for it or cancel it."
        );
    }

    /// Decision record: `docs/adr/0078-dictation-id-argument.md`.
    #[test]
    fn get_takes_the_id_by_another_name_than_the_clipboards_entry() {
        let get = spec(GET);
        assert!(get.properties().contains_key("id"));
        assert!(!get.properties().contains_key("entry"));
        assert_eq!(get.positional(), ["id"]);
    }

    #[test]
    fn the_microphone_decision_table() {
        assert_eq!(mic_access(Permission::NotNeeded), MicAccess::Go);
        assert_eq!(mic_access(Permission::Granted), MicAccess::Go);
        assert_eq!(
            mic_access(Permission::Missing { can_request: true }),
            MicAccess::Ask
        );
        assert_eq!(
            mic_access(Permission::Missing { can_request: false }),
            MicAccess::Blocked
        );
        assert_eq!(mic_refusal(MicAccess::Go), None);
        let asked = mic_refusal(MicAccess::Ask).unwrap();
        assert!(asked.contains("asks"), "{asked}");
        let blocked = mic_refusal(MicAccess::Blocked).unwrap();
        if cfg!(target_os = "macos") {
            assert!(
                blocked.contains("System Settings → Privacy & Security → Microphone"),
                "{blocked}"
            );
        }
        assert!(!blocked.contains("%{"), "{blocked}");
    }

    fn secret_dictation() -> Dictation {
        let mut d = Dictation {
            id: "20261126-101500-1a2b".into(),
            started_at: 1,
            duration_ms: 2_000,
            state: State::Done,
            waiting: None,
            recovered: false,
            consumed: 0,
            chunks: Vec::new(),
            text: "the secret words".into(),
            edited_at: None,
            text_lang: None,
            model: Some("small-q5_1".into()),
            app: None,
            labels: Vec::new(),
            audio: Audio::Kept,
            gaps: Vec::new(),
            error: None,
            failure: None,
            versions: Vec::new(),
            continued: None,
            stopped_by: None,
            quiet: None,
            learned: Vec::new(),
            pasted_at: None,
        };
        d.chunks.push(Chunk {
            start: 0,
            end: 100,
            lang: "en".into(),
            p: Some(0.9),
            source: crate::service::dictation::ChunkSource::Detected,
            text: "the chunk words".into(),
            dropped_stock: false,
            decode_ms: 5,
            mark: None,
        });
        d
    }

    #[test]
    fn status_and_list_carry_no_text_and_get_does() {
        let snapshot = Snapshot {
            dictations: vec![secret_dictation()],
            recording: None,
            model_id: "small-q5_1",
            model: ModelState::Ready,
            mic: Some(MicProblem::Failed("busy".into())),
            loaded: true,
            tags: Vec::new(),
            revision: 1,
            ..Snapshot::default()
        };
        for answer in [
            status(&snapshot, None, None),
            list(&snapshot, &json!({})).unwrap(),
        ] {
            let text = answer.to_string();
            assert!(
                !text.contains("secret") && !text.contains("chunk words"),
                "{text}"
            );
        }
        let listed = &list(&snapshot, &json!({})).unwrap()["dictations"][0];
        assert_eq!(listed["has_text"], true);
        assert_eq!(listed["chunks"], 1);
        assert_eq!(listed["state"], "done");
        let status = status(&snapshot, Some(Duration::from_millis(2_999)), None);
        assert_eq!(status["recording_seconds"], 2);
        assert_eq!(
            status["model"],
            json!({ "state": "ready", "id": "small-q5_1" })
        );
        assert_eq!(status["microphone"]["problem"], "failed");
        assert_eq!(status["language_hint"], Value::Null);
        let hinted = Snapshot {
            language_hint: Some(LangCode("de".into())),
            ..snapshot.clone()
        };
        assert_eq!(super::status(&hinted, None, None)["language_hint"], "de");
        let got = text(&snapshot, "20261126-101500-1a2b").unwrap();
        assert_eq!(got["text"], "the secret words");
        let missing = text(&snapshot, "nope").unwrap_err();
        assert!(missing.contains("nope") && missing.contains("dictation.list"));
    }

    /// The service over `rig`, once it loaded what is saved.
    fn running(rig: &Rig) -> DictationHandle {
        let handle = DictationHandle::start(rig.deps(), settings()).unwrap();
        wait_for("the load", || handle.snapshot().loaded);
        handle
    }

    #[test]
    fn list_answers_from_the_running_services_snapshot() {
        let rig = rig("commands-list");
        let (edited, plain) = ("20261120T000000-0001", "20261121T000000-0002");
        for id in [edited, plain] {
            saved(&rig.store(), id, State::Done, None);
        }
        let handle = running(&rig);
        handle.edit(edited, "Buy milk,\n  and bread.").unwrap();
        let tag = handle.tag_add(edited, "Shop").unwrap();
        let snapshot = handle.snapshot();
        let find = |args: Value| list(&snapshot, &args).unwrap()["dictations"].clone();
        let ids = |rows: Value| -> Vec<String> {
            let rows = rows.as_array().unwrap().iter();
            rows.map(|row| row["id"].as_str().unwrap().into()).collect()
        };
        assert_eq!(ids(find(json!({}))), [plain, edited], "the newest first");
        let found = find(json!({ "query": "BREAD" }));
        assert_eq!(ids(found.clone()), [edited]);
        assert_eq!(found[0]["snippet"], "Buy milk,\n  and bread.");
        assert_eq!(found[0]["tags"], json!(["Shop"]));
        let edit = snapshot.dictations.iter().find(|d| d.id == edited);
        let edited_at = edit.unwrap().edited_at.expect("edited");
        assert_eq!(found[0]["edited_at_ms"], edited_at);
        assert_eq!(
            ids(find(json!({ "query": "kept" }))),
            [plain],
            "the text before the edit is not found"
        );
        assert_eq!(ids(find(json!({ "tag": tag.id }))), [edited]);
        handle.shutdown();
    }

    #[test]
    fn actions_answers_from_the_running_services_snapshot() {
        let rig = rig("commands-actions");
        rig.choose_text(ModelKind::Gemma4E2b, Keep::default());
        let handle = running(&rig);
        let own = handle.action_add("Shout", "Write it in capitals.").unwrap();
        let ids = || -> Vec<String> {
            let answer = actions(&handle.snapshot());
            let list = answer["actions"].as_array().unwrap().iter();
            list.map(|a| a["id"].as_str().unwrap().into()).collect()
        };
        assert_eq!(
            ids(),
            [
                actions::CLEAN_UP,
                actions::SUMMARIZE,
                actions::TRANSLATE,
                &own.id
            ],
            "the small model is not offered the prompt action"
        );
        let answer = actions(&handle.snapshot());
        assert_eq!(answer["actions"][3], action_answer(&own));
        assert_eq!(answer["rewriter"], "absent");
        assert_eq!(answer["running"], Value::Null);
        assert_eq!(answer["failure"], Value::Null);
        rig.choose_text(ModelKind::Gemma4E4b, Keep::default());
        wait_for("the larger model's offer", || {
            ids().contains(&actions::AS_PROMPT.to_string())
        });
        handle.shutdown();
    }

    #[test]
    fn status_answers_from_the_running_services_snapshot() {
        let rig = rig("commands-status");
        rig.install();
        rig.install_text(ModelKind::Gemma4E4b);
        let handle = running(&rig);
        let now = || status(&handle.snapshot(), handle.elapsed(), handle.paused_for());
        let idle = now();
        assert_eq!(idle["loaded"], true);
        assert_eq!(idle["dictations"], 0);
        assert_eq!(idle["recording"], Value::Null);
        assert_eq!(idle["recording_seconds"], Value::Null);
        assert_eq!(
            idle["model"],
            json!({ "state": "ready", "id": settings().model })
        );
        let text = &idle["text_model"];
        assert_eq!(text["chosen"], "gemma-4-e4b");
        assert_eq!(text["advised"], "gemma-4-e4b");
        let states = |answer: &Value, key: &str| -> Vec<Value> {
            let models = answer["text_model"]["models"].as_array().unwrap().iter();
            models.map(|model| model[key].clone()).collect()
        };
        assert_eq!(states(&idle, "state"), ["missing", "ready", "missing"]);
        assert_eq!(states(&idle, "in_memory"), [false, false, false]);
        assert_eq!(
            text["models"][2]["bytes"],
            text_model(ModelKind::Gemma4_12b).file.bytes
        );
        rig.load_text();
        wait_for("the model in memory", || {
            states(&now(), "in_memory") == [false, true, false]
        });

        let id = handle.start_recording().unwrap();
        handle.pause().unwrap();
        let paused = now();
        assert_eq!(paused["recording"], json!(id));
        assert_eq!(paused["recording_seconds"], 0);
        assert_eq!(paused["paused"], true);
        assert_eq!(paused["dictations"], 1);
        handle.shutdown();
    }

    #[test]
    fn status_says_whether_and_how_long_the_recording_is_paused() {
        let words = |answer: Value| {
            (
                answer["recording_seconds"].clone(),
                answer["paused"].clone(),
                answer["paused_seconds"].clone(),
            )
        };
        let recording = Snapshot {
            recording: Some("20261203-101500-1a2b".into()),
            ..Snapshot::default()
        };
        let elapsed = Some(Duration::from_millis(61_500));
        assert_eq!(
            words(status(&recording, elapsed, None)),
            (json!(61), json!(false), Value::Null),
            "writing"
        );
        assert_eq!(
            words(status(
                &recording,
                elapsed,
                Some(Duration::from_millis(999))
            )),
            (json!(61), json!(true), json!(0)),
            "just paused"
        );
        assert_eq!(
            words(status(&recording, elapsed, Some(Duration::from_secs(600)))),
            (json!(61), json!(true), json!(600)),
            "paused long; the recording time stands still"
        );
        let idle = status(&Snapshot::default(), None, None);
        assert_eq!(idle["recording"], Value::Null);
        assert_eq!(
            words(idle),
            (Value::Null, json!(false), Value::Null),
            "nothing records"
        );
    }

    #[test]
    fn every_service_error_has_a_sentence() {
        let errors = [
            Error::Refused(Refusal::AlreadyRecording),
            Error::Refused(Refusal::NoAudio),
            Error::NotRecording,
            Error::Unknown("x".into()),
            Error::NoText,
            Error::Mic(MicProblem::NoDevice),
            Error::Mic(MicProblem::Failed("gone".into())),
            Error::Mic(MicProblem::Silent),
            Error::Failed(Fault::other("disk")),
            Error::Stopped,
            Error::TextOff,
            Error::UnknownTag("x".into()),
            Error::TagName(NameError::Empty),
            Error::TagName(NameError::TooLong),
            Error::TagName(NameError::Taken("Work".into())),
            Error::SystemTag,
            Error::UntaggedWithTags,
            Error::HeardAndWritten,
            Error::UnknownBuiltin("x".into()),
            Error::Refused(Refusal::EmptyText),
            Error::Speaker(SpeakerProblem::NoDevice),
            Error::Speaker(SpeakerProblem::Failed("unplugged".into())),
            Error::PastEnd { duration_ms: 2_000 },
        ];
        for error in errors {
            let reason = reason(&error);
            assert!(reason.ends_with('.') || reason == "disk", "{reason}");
            assert!(reason.chars().next().unwrap().is_uppercase() || reason == "disk");
        }
        assert!(reason(&Error::Mic(MicProblem::Failed("gone".into()))).contains("gone"));
    }

    fn tagged_snapshot() -> Snapshot {
        use crate::service::tags;
        let work = Tag {
            id: "t0001".into(),
            name: "Работа".into(),
            created_at: 5,
        };
        let mut secret = secret_dictation();
        secret.labels = vec!["t0001".into(), "t9999".into()];
        let mut plain = secret_dictation();
        plain.id = "20261126T101400-0002".into();
        plain.started_at = 0;
        plain.text = "nothing to hide".into();
        let dictations = vec![secret, plain];
        Snapshot {
            tags: tags::uses(&[work], &dictations),
            dictations,
            loaded: true,
            ..Snapshot::default()
        }
    }

    #[test]
    fn list_without_arguments_is_every_row_with_its_tag_names_and_no_text() {
        let snapshot = tagged_snapshot();
        let listed = list(&snapshot, &json!({})).unwrap();
        let rows = listed["dictations"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0]["tags"],
            json!(["Работа"]),
            "the unknown id is left out"
        );
        assert_eq!(rows[1]["tags"], json!([]));
        let mut keys: Vec<&String> = rows[0].as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "app",
                "audio",
                "chunks",
                "duration_ms",
                "edited_at_ms",
                "error",
                "has_text",
                "id",
                "model",
                "recovered",
                "started_at_ms",
                "state",
                "tags",
                "waiting"
            ],
            "today's fields plus tags, no snippet"
        );
        assert!(!listed.to_string().contains("secret"));
        assert_eq!(
            tags(&snapshot),
            json!({ "tags": [{ "id": "t0001", "name": "Работа", "count": 1, "created_at_ms": 5, "system": false }] })
        );
    }

    #[test]
    fn list_filters_and_a_query_adds_a_snippet() {
        let snapshot = tagged_snapshot();
        let ids = |args: Value| -> Vec<String> {
            list(&snapshot, &args).unwrap()["dictations"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(ids(json!({ "tag": "работа" })), ["20261126-101500-1a2b"]);
        assert_eq!(ids(json!({ "tag": ["t0001"] })), ["20261126-101500-1a2b"]);
        assert_eq!(ids(json!({ "untagged": true })), ["20261126T101400-0002"]);
        assert_eq!(ids(json!({ "limit": 0 })), Vec::<String>::new());
        assert_eq!(
            ids(json!({ "since": "1970-01-01T00:00:00.001Z" })),
            ["20261126-101500-1a2b"]
        );
        assert_eq!(
            ids(json!({ "until": "1970-01-01T00:00:00.001Z" })),
            ["20261126T101400-0002"]
        );
        let found = list(&snapshot, &json!({ "query": "SECRET" })).unwrap();
        assert_eq!(found["dictations"].as_array().unwrap().len(), 1);
        assert_eq!(found["dictations"][0]["snippet"], "the secret words");
        let unknown = list(&snapshot, &json!({ "tag": "nope" })).unwrap_err();
        assert!(
            unknown.contains("nope") && unknown.contains(TAGS),
            "{unknown}"
        );
        let both = list(&snapshot, &json!({ "tag": "t0001", "untagged": true })).unwrap_err();
        assert!(both.contains("not both"), "{both}");
        for wrong in [json!({ "tag": 7 }), json!({ "tag": ["a", 1] })] {
            assert!(list(&snapshot, &wrong).unwrap_err().contains("`tag`"));
        }
        let bad = list(&snapshot, &json!({ "since": "yesterday" })).unwrap_err();
        assert!(
            bad.contains("yesterday") && bad.contains("YYYY-MM-DD"),
            "{bad}"
        );
    }

    #[test]
    fn a_query_finds_the_edited_text_and_not_the_recognized_words() {
        let mut edited = secret_dictation();
        edited.chunks[0].text = "w1.".into();
        edited.text = "Buy milk,\n  and bread.".into();
        edited.edited_at = Some(5_000);
        let snapshot = Snapshot {
            dictations: vec![edited],
            loaded: true,
            ..Snapshot::default()
        };
        let found = list(&snapshot, &json!({ "query": "BREAD" })).unwrap();
        assert_eq!(found["dictations"][0]["snippet"], "Buy milk,\n  and bread.");
        assert_eq!(found["dictations"][0]["edited_at_ms"], 5_000);
        let gone = list(&snapshot, &json!({ "query": "w1" })).unwrap();
        assert_eq!(gone["dictations"], json!([]), "the old text is not found");
    }

    #[test]
    fn the_text_actions_answer_leaves_out_what_the_chosen_model_is_not_offered() {
        use crate::service::SavedActions;
        let ids = |kind| -> Vec<String> {
            let snapshot = Snapshot {
                actions: actions::offered(&SavedActions::default(), kind),
                ..Snapshot::default()
            };
            actions(&snapshot)["actions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a["id"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(
            ids(ModelKind::Gemma4E2b),
            [actions::CLEAN_UP, actions::SUMMARIZE, actions::TRANSLATE]
        );
        assert!(ids(ModelKind::Gemma4E4b).contains(&actions::AS_PROMPT.to_string()));
    }

    /// The E2B file there, the other text models missing, E4B chosen and advised.
    fn text_models() -> TextModels {
        TextModels {
            chosen: ModelKind::Gemma4E4b,
            advised: Some(ModelKind::Gemma4E4b),
            models: TEXT_MODELS
                .iter()
                .map(|model| TextModelState {
                    kind: model.kind,
                    state: if model.kind == ModelKind::Gemma4E2b {
                        ModelState::Ready
                    } else {
                        ModelState::Missing
                    },
                })
                .collect(),
            ..TextModels::default()
        }
    }

    #[test]
    fn status_lists_every_text_model_with_the_choice_and_the_advice() {
        let snapshot = Snapshot {
            text_model: text_models(),
            ..Snapshot::default()
        };
        let status = status(&snapshot, None, None);
        assert_eq!(status["text_model"]["chosen"], "gemma-4-e4b");
        assert_eq!(status["text_model"]["advised"], "gemma-4-e4b");
        assert_eq!(status["text_model"]["models"][0]["state"], "ready");
        assert_eq!(status["text_model"]["models"][0]["in_memory"], false);
        assert_eq!(
            status["text_model"]["models"][2]["bytes"],
            text_model(ModelKind::Gemma4_12b).file.bytes
        );
    }

    #[test]
    fn status_marks_only_the_text_model_in_memory() {
        let snapshot = Snapshot {
            text_model: TextModels {
                loaded: Some(ModelKind::Gemma4E4b),
                ..text_models()
            },
            ..Snapshot::default()
        };
        let status = status(&snapshot, None, None);
        let in_memory: Vec<&Value> = status["text_model"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|model| &model["in_memory"])
            .collect();
        assert_eq!(in_memory, [false, true, false]);
    }

    #[test]
    fn only_a_list_with_a_query_reads_content_like_get() {
        let list = spec(LIST);
        assert!(!list.rules.reads_content);
        assert!(!list.reads_content_in(&json!({})));
        assert!(!list.reads_content_in(&json!({ "tag": "work", "limit": 3 })));
        assert!(!list.reads_content_in(&json!({ "query": null })));
        assert!(list.reads_content_in(&json!({ "query": "milk" })));
        assert!(
            list.reads_content_in(&json!({ "query": "" })),
            "even an empty one"
        );
        assert!(spec(GET).reads_content_in(&json!({ "id": "x" })));
        for name in [
            TAGS,
            TAG_ADD,
            TAG_REMOVE,
            TAG_RENAME,
            TAG_DELETE,
            REPLACEMENTS,
            REPLACEMENT_ADD,
            REPLACEMENT_REMOVE,
            VOICE_PHRASES,
            VOICE_PHRASE_ADD,
            VOICE_PHRASE_REMOVE,
        ] {
            assert!(
                !spec(name).reads_content_in(&json!({ "query": "x" })),
                "{name}"
            );
        }
    }

    #[test]
    fn the_new_parameters_fit_their_specs() {
        use toolcrab_core::validate_args;
        let ok = [
            (LIST, json!({})),
            (
                LIST,
                json!({ "tag": "a", "untagged": false, "since": "2026-11-26", "limit": 0 }),
            ),
            (
                LIST,
                json!({ "tag": ["a", "b"], "until": "x", "app": "y", "query": "z" }),
            ),
            (TAGS, json!({})),
            (TAG_ADD, json!({ "id": "x", "tag": "work" })),
            (TAG_REMOVE, json!({ "id": "x", "tag": "work" })),
            (TAG_RENAME, json!({ "tag": "work", "name": "job" })),
            (TAG_DELETE, json!({ "tag": "work" })),
            (REPLACEMENTS, json!({})),
            (
                REPLACEMENT_ADD,
                json!({ "heard": "клод код", "written": "Claude Code" }),
            ),
            (REPLACEMENT_ADD, json!({ "heard": "эм", "written": "" })),
            (REPLACEMENT_REMOVE, json!({ "heard": "эм" })),
            (VOICE_PHRASES, json!({})),
            (
                VOICE_PHRASE_ADD,
                json!({ "command": "new_line", "phrase": "next one" }),
            ),
            (
                VOICE_PHRASE_REMOVE,
                json!({ "command": "delete_last", "phrase": "" }),
            ),
            (DELETE_PROMPTS, json!({})),
            (DISMISS_LANGUAGE_HINT, json!({})),
            (EDIT, json!({ "id": "x", "text": "New words." })),
            (PLAY, json!({ "id": "x" })),
            (PLAY, json!({ "id": "x", "from_ms": 0 })),
            (PLAY, json!({ "id": "x", "from_ms": 12_500 })),
            (PLAY_STOP, json!({})),
        ];
        for (name, args) in ok {
            assert_eq!(validate_args(&spec(name), &args), Ok(()), "{name} {args}");
        }
        let wrong = [
            (LIST, json!({ "limit": -1 })),
            (LIST, json!({ "untagged": "yes" })),
            (TAG_ADD, json!({ "id": "x" })),
            (TAG_RENAME, json!({ "tag": "work" })),
            (TAG_DELETE, json!({})),
            (REPLACEMENT_ADD, json!({ "heard": "эм" })),
            (REPLACEMENT_ADD, json!({ "written": "x" })),
            (REPLACEMENT_REMOVE, json!({})),
            (VOICE_PHRASE_ADD, json!({ "command": "stop" })),
            (VOICE_PHRASE_ADD, json!({ "phrase": "that will do" })),
            (
                VOICE_PHRASE_ADD,
                json!({ "command": "pause", "phrase": "that will do" }),
            ),
            (
                VOICE_PHRASE_ADD,
                json!({ "command": "Stop", "phrase": "that will do" }),
            ),
            (VOICE_PHRASE_REMOVE, json!({ "command": "stop" })),
            (EDIT, json!({ "id": "x" })),
            (EDIT, json!({ "text": "x" })),
            (PLAY, json!({})),
            (PLAY, json!({ "id": "x", "from_ms": -1 })),
            (PLAY, json!({ "id": "x", "from_ms": "5" })),
        ];
        for (name, args) in wrong {
            assert!(validate_args(&spec(name), &args).is_err(), "{name} {args}");
        }
        assert_eq!(spec(TAG_ADD).positional(), ["id", "tag"]);
        assert_eq!(spec(TAG_RENAME).positional(), ["tag", "name"]);
        assert_eq!(spec(TAG_DELETE).positional(), ["tag"]);
        assert_eq!(spec(REPLACEMENT_ADD).positional(), ["heard", "written"]);
        assert_eq!(spec(REPLACEMENT_REMOVE).positional(), ["heard"]);
        assert_eq!(spec(VOICE_PHRASE_ADD).positional(), ["command", "phrase"]);
        assert_eq!(
            spec(VOICE_PHRASE_REMOVE).positional(),
            ["command", "phrase"]
        );
        assert_eq!(spec(EDIT).positional(), ["id", "text"]);
        assert_eq!(spec(PLAY).positional(), ["id"]);
    }

    #[test]
    fn dates_and_date_times_parse_to_unix_milliseconds() {
        /// 2026-11-26 00:00:00 UTC.
        const DAY: u64 = 1_795_651_200_000;
        assert_eq!(moment("2026-11-26"), Ok(DAY), "midnight UTC");
        assert_eq!(moment("2026-11-26T00:00:00Z"), Ok(DAY));
        assert_eq!(moment("2026-11-26t00:00:00z"), Ok(DAY));
        assert_eq!(moment("2026-11-26 00:00:00Z"), Ok(DAY));
        assert_eq!(moment("2026-11-26T09:30:15Z"), Ok(DAY + 34_215_000));
        assert_eq!(moment("2026-11-26T02:00:00+02:00"), Ok(DAY));
        assert_eq!(moment("2026-11-25T19:00:00-05:00"), Ok(DAY));
        assert_eq!(moment("2026-11-26T00:00:00.5Z"), Ok(DAY + 500));
        assert_eq!(moment("2026-11-26T00:00:00.123456Z"), Ok(DAY + 123));
        assert_eq!(moment("1970-01-01"), Ok(0));
        assert_eq!(moment("2024-02-29"), Ok(1_709_164_800_000), "a leap day");
        for wrong in [
            "",
            "yesterday",
            "2026-11-26T",
            "2026-11-26T09:30",
            "2026-11-26T09:30:00",
            "2026-11-26T09:30:00+0200",
            "2026-11-26T09:30:00+02",
            "2026-11-26T09:30:00.Z",
            "2026-11-26T24:00:00Z",
            "2026-11-26T09:60:00Z",
            "2026-11-26T09:30:60Z",
            "2026-11-26T09:30:00+24:00",
            "2026-13-01",
            "2026-00-10",
            "2026-02-29",
            "2026-04-31",
            "2026-11-26x",
            "26-11-2026",
            "2026/11/26",
            "1969-12-31",
            "1970-01-01T00:00:00+00:01",
            "２０２６-11-26",
        ] {
            let error = moment(wrong).unwrap_err();
            assert!(error.contains("YYYY-MM-DD"), "{wrong:?}: {error}");
        }
    }

    fn assert_reads_in_every_language(what: &str, says: impl Fn(&str) -> String) {
        let english = says("en");
        for locale in toolcrab_ui::i18n::LANGUAGES.map(|language| language.code) {
            let text = says(locale);
            assert!(
                !text.is_empty() && !text.contains("%{") && !text.contains("dictation."),
                "{what} {locale}: {text}"
            );
            if locale != "en" {
                assert_ne!(text, english, "{what} {locale}");
            }
        }
    }

    #[test]
    fn every_refused_text_action_reads_in_every_language() {
        for error in [
            ActionError::EmptyName,
            ActionError::NameTooLong,
            ActionError::NameTaken("X".into()),
            ActionError::EmptyInstruction,
            ActionError::InstructionTooLong,
            ActionError::TooMany,
            ActionError::Builtin,
            ActionError::NotBuiltin,
            ActionError::Unknown("a7f3a".into()),
            ActionError::TooSmallModel(actions::AS_PROMPT.into()),
        ] {
            assert_reads_in_every_language(&format!("{error:?}"), |locale| {
                action_refusal(locale, &error)
            });
        }
        let uk = |error: ActionError| action_refusal("uk", &error);
        assert_eq!(
            uk(ActionError::NotBuiltin),
            "Початкова інструкція є лише у вбудованої дії."
        );
        assert_eq!(
            uk(ActionError::Unknown("a7f3a".into())),
            "Цієї дії вже немає."
        );
        assert_eq!(
            uk(ActionError::TooSmallModel(actions::AS_PROMPT.into())),
            "Вибрана текстова модель замала для цієї дії. Виберіть більшу в Налаштуваннях → \
             Текстова модель."
        );
    }

    #[test]
    fn every_refused_own_voice_command_reads_in_every_language() {
        for error in [
            CommandError::EmptyName,
            CommandError::NameTooLong,
            CommandError::NoPhrase,
            CommandError::Phrase("x".into(), PhraseError::TooShort),
            CommandError::EmptyText,
            CommandError::TextTooLong,
            CommandError::Unknown("v7f3a".into()),
        ] {
            assert_reads_in_every_language(&format!("{error:?}"), |locale| {
                voice_command_refusal(locale, &error)
            });
        }
        let unknown = CommandError::Unknown("v7f3a".into());
        assert_eq!(
            voice_command_refusal("en", &unknown),
            "This voice command does not exist any more."
        );
        assert_eq!(
            voice_command_refusal("uk", &unknown),
            "Цієї голосової команди вже немає."
        );
    }

    #[test]
    fn a_call_refused_for_an_id_answers_with_the_id_and_what_to_do_next() {
        assert_eq!(
            reason(&Error::Action(ActionError::Unknown("a7f3a".into()))),
            "No text action `a7f3a`; see dictation.actions for the ids."
        );
        assert_eq!(
            reason(&Error::Action(ActionError::TooSmallModel(
                actions::AS_PROMPT.into()
            ))),
            "The chosen text model is too small for the text action `as_prompt`; choose a larger \
             one in the setting text.model."
        );
        assert_eq!(
            reason(&Error::Action(ActionError::NotBuiltin)),
            "Only a built-in action has a shipped instruction."
        );
        assert_eq!(
            reason(&Error::VoiceCommand(CommandError::Unknown("v7f3a".into()))),
            "No voice command `v7f3a`; see dictation.voice_commands for them."
        );
    }

    #[test]
    fn a_refused_tag_name_reads_in_every_language() {
        for locale in ["en", "ru", "uk", "ja"] {
            for error in [
                NameError::Empty,
                NameError::TooLong,
                NameError::Taken("Работа".into()),
            ] {
                let text = name_refusal(locale, &error);
                assert!(
                    !text.contains("%{") && !text.starts_with("dictation."),
                    "{locale} {text}"
                );
            }
            assert!(name_refusal(locale, &NameError::TooLong).contains("40"));
            assert!(name_refusal(locale, &NameError::Taken("Работа".into())).contains("Работа"));
        }
    }

    /// The system's words, in every place an error keeps them.
    const RAW: &str = "os error 13";

    fn every_error() -> Vec<Error> {
        let state = crate::service::State::Pending;
        let action = crate::service::dictation::Action::Edit;
        let mut all = vec![
            Error::Stopped,
            Error::Refused(Refusal::EmptyText),
            Error::Refused(Refusal::NothingToUndo),
            Error::Refused(Refusal::Wrong { action, state }),
            Error::Refused(Refusal::NoAudio),
            Error::Refused(Refusal::AlreadyRecording),
            Error::Refused(Refusal::IdTaken),
            Error::Refused(Refusal::Backwards { consumed: 5, at: 3 }),
            Error::Refused(Refusal::BadChunk),
            Error::NotRecording,
            Error::Unknown("x".into()),
            Error::UnknownTag("x".into()),
            Error::TagName(NameError::Taken("X".into())),
            Error::SystemTag,
            Error::UntaggedWithTags,
            Error::HeardAndWritten,
            Error::Replacement(EntryError::Same),
            Error::UnknownBuiltin("x".into()),
            Error::VoicePhrase(PhraseError::TooShort),
            Error::VoiceCommand(CommandError::NoPhrase),
            Error::Model(ModelRefusal::Unknown("x".into())),
            Error::Model(ModelRefusal::Chosen),
            Error::Model(ModelRefusal::Downloading),
            Error::NoText,
            Error::Mic(MicProblem::Silent),
            Error::Mic(MicProblem::NoDevice),
            Error::Mic(MicProblem::Failed(RAW.into())),
            Error::Mic(MicProblem::DiskFull),
            Error::Speaker(SpeakerProblem::NoDevice),
            Error::Speaker(SpeakerProblem::Failed(RAW.into())),
            Error::PastEnd { duration_ms: 5 },
            Error::Busy,
            Error::NoModel,
            Error::NoReview("x".into()),
            Error::Pasting,
            Error::Continuing,
            Error::Sending,
            Error::Action(ActionError::TooSmallModel(actions::AS_PROMPT.into())),
            Error::NoActionGiven,
            Error::NoTargetLanguage,
            Error::ActionRunning,
            Error::NoRewriter,
            Error::TextOff,
        ];
        for cause in Cause::ALL {
            let reason = RAW.into();
            let fault = Fault { cause, reason };
            all.extend([Error::Failed(fault.clone()), Error::Logged(fault)]);
        }
        all
    }

    #[test]
    fn no_refusal_shows_its_english_reason_in_another_language() {
        for error in every_error() {
            assert_reads_in_every_language(&format!("{error:?}"), |locale| {
                refusal_text(locale, &error)
            });
            let english = reason(&error);
            for locale in toolcrab_ui::i18n::LANGUAGES.map(|language| language.code) {
                let text = refusal_text(locale, &error);
                assert!(!text.contains(RAW), "{locale}: {text}");
                if locale != "en" {
                    assert!(!text.contains(&english), "{locale}: {text}");
                }
            }
            let not_running = refusal_text("en", &error) == refusal_text("en", &Error::Stopped);
            assert_eq!(not_running, error == Error::Stopped, "{error:?}");
        }
    }

    #[test]
    fn a_file_error_says_what_to_do_and_keeps_its_reason_for_the_cli() {
        let failed = |cause| {
            let reason = "cannot save dictation 7f3a: os error 13".into();
            Error::Failed(Fault { cause, reason })
        };
        for (cause, says) in [
            (Cause::NoPermission, "permissions"),
            (Cause::DiskFull, "Free some space"),
            (Cause::FileGone, "moved or deleted"),
            (Cause::Other, "Try again"),
        ] {
            let text = refusal_text("en", &failed(cause));
            assert!(text.contains(says), "{cause:?}: {text}");
            assert_eq!(
                reason(&failed(cause)),
                "cannot save dictation 7f3a: os error 13"
            );
        }
    }

    #[test]
    fn a_failed_device_keeps_its_reason_for_the_cli_only() {
        let mic = Error::Mic(MicProblem::Failed(RAW.into()));
        assert_eq!(reason(&mic), "The microphone failed: os error 13.");
        let speaker = Error::Speaker(SpeakerProblem::Failed(RAW.into()));
        assert_eq!(reason(&speaker), "The audio output failed: os error 13.");
    }

    #[test]
    fn a_failed_dictation_reads_in_every_language() {
        for failure in Failure::ALL {
            assert_reads_in_every_language(&format!("{failure:?}"), |locale| {
                toolcrab_ui::i18n::text_in(locale, failure.text(), &[])
            });
        }
    }

    #[test]
    fn a_poll_asks_status_with_the_call_number() {
        let answer = poll(7);
        assert_eq!(answer["call"], 7);
        assert_eq!(answer["poll"]["command"], STATUS);
        assert_eq!(answer["poll"]["args"], json!({ "call": 7 }));
        assert!(
            toolcrab_core::validate_args(&spec(STATUS), &answer["poll"]["args"]).is_ok(),
            "the poll's arguments fit the spec"
        );
    }

    #[test]
    fn a_microphone_that_did_not_open_says_it_is_blocked_only_when_it_reads_blocked() {
        const BLOCKED: Permission = Permission::Missing { can_request: false };
        let blocked = mic_refusal(MicAccess::Blocked).unwrap();
        let failed = Error::Mic(MicProblem::Failed("0x80070005".into()));
        assert_eq!(start_reason(&failed, BLOCKED), blocked, "no raw error");
        assert_eq!(
            start_reason(&Error::Mic(MicProblem::Silent), BLOCKED),
            blocked
        );
        for permission in [
            Permission::NotNeeded,
            Permission::Granted,
            Permission::Missing { can_request: true },
        ] {
            assert_eq!(
                start_reason(&failed, permission),
                reason(&failed),
                "the switches allow it: the raw error as before"
            );
        }
        for other in [
            Error::Mic(MicProblem::NoDevice),
            Error::Mic(MicProblem::DiskFull),
            Error::Refused(Refusal::AlreadyRecording),
        ] {
            assert_eq!(start_reason(&other, BLOCKED), reason(&other), "{other:?}");
        }
    }
}
