//! The dictation's commands: their specs, the answers of the reads (metadata only, except
//! `get`), the microphone-permission decision of a start and the reasons a call failed. Agents
//! never start a recording: `toggle` and `start` are `user_only`, which the app refuses to
//! agents. Every call that changes something runs on the feature's call thread
//! (`calls::Calls`) and answers through `status --call`.

use std::time::Duration;

use serde_json::{Value, json};
use toolcrab_core::{CommandSpec, Effect, LogArgs};
use toolcrab_platform::Permission;
use toolcrab_ui::key;

use crate::service::{Dictation, Error, MicProblem, ModelState, Refusal, Snapshot};

pub const TOGGLE: &str = "dictation.toggle";
pub const START: &str = "dictation.start";
pub const STOP: &str = "dictation.stop";
pub const DISCARD: &str = "dictation.discard";
pub const STATUS: &str = "dictation.status";
pub const LIST: &str = "dictation.list";
pub const GET: &str = "dictation.get";
pub const COPY: &str = "dictation.copy";
pub const PASTE: &str = "dictation.paste";
pub const RETRY: &str = "dictation.retry";
pub const DELETE: &str = "dictation.delete";
pub const MODEL_DOWNLOAD: &str = "dictation.model_download";
pub const MODEL_CANCEL: &str = "dictation.model_cancel";

/// The UI text of a start refused while the system asks for microphone access.
pub const MIC_ASKED: &str = key!("dictation.refusal.mic_asked");
/// The UI text of a start refused while microphone access is off.
pub const MIC_BLOCKED: &str = key!("dictation.refusal.mic_blocked");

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

/// The decision for a start under `permission` (`toolcrab_platform::microphone`).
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

fn plain(name: &str, description: &str, effect: Effect) -> CommandSpec {
    CommandSpec::without_params(name, description, effect).logs(LogArgs::All)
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
        plain(
            STOP,
            "Stop the dictation that records. It is transcribed once the speech model is there.",
            Effect::Changes,
        ),
        plain(
            DISCARD,
            "Stop the dictation that records and delete it with its audio.",
            Effect::Changes,
        ),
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
        CommandSpec::without_params(
            LIST,
            "List the dictations, newest first: ids, states, times and lengths, no text.",
            Effect::ReadOnly,
        ),
        CommandSpec {
            effect: Effect::ReadOnly,
            ..id_spec(GET, "Get the text of one dictation.", Effect::ReadOnly)
        }
        .reads_content(),
        id_spec(
            COPY,
            "Copy the text of a dictation to the clipboard.",
            Effect::Changes,
        ),
        id_spec(
            PASTE,
            "Paste the text of a dictation into the app in front. It is copied first.",
            Effect::Changes,
        ),
        id_spec(
            RETRY,
            "Transcribe a failed dictation again from where it stopped.",
            Effect::Changes,
        ),
        id_spec(
            DELETE,
            "Delete a dictation with its text and audio.",
            Effect::Destructive,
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
    ]
}

/// The answer of a command whose call `number` runs on the call thread.
pub fn poll(number: u64) -> Value {
    json!({ "call": number, "poll": { "command": STATUS, "args": { "call": number } } })
}

fn word<T: serde::Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// One dictation without its text or its chunks' texts.
pub fn describe(d: &Dictation) -> Value {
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
    })
}

/// `list`: every dictation, newest first.
pub fn list(snapshot: &Snapshot) -> Value {
    json!({ "dictations": snapshot.dictations.iter().map(describe).collect::<Vec<_>>() })
}

fn mic_word(problem: &MicProblem) -> Value {
    match problem {
        MicProblem::Silent => json!({ "problem": "silent" }),
        MicProblem::NoDevice => json!({ "problem": "no_device" }),
        MicProblem::Failed(why) => json!({ "problem": "failed", "reason": why }),
        MicProblem::DiskFull => json!({ "problem": "disk_full" }),
    }
}

/// `status`: what records for how long, the model, the microphone and how many dictations.
pub fn status(snapshot: &Snapshot, elapsed: Option<Duration>) -> Value {
    let model = match &snapshot.model {
        ModelState::Missing => json!({ "state": "missing" }),
        ModelState::Downloading { done, total } => {
            json!({ "state": "downloading", "done_bytes": done, "total_bytes": total })
        }
        ModelState::Ready => json!({ "state": "ready" }),
        ModelState::Failed(why) => json!({ "state": "failed", "reason": why }),
    };
    let mut model = model;
    model["id"] = json!(snapshot.model_id);
    json!({
        "recording": snapshot.recording,
        "recording_seconds": elapsed.map(|elapsed| elapsed.as_secs()),
        "model": model,
        "microphone": snapshot.mic.as_ref().map(mic_word),
        "dictations": snapshot.dictations.len(),
        "loaded": snapshot.loaded,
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

/// Why a call changed nothing, for the CLI and agents.
pub fn reason(error: &Error) -> String {
    match error {
        Error::Refused(Refusal::AlreadyRecording) => {
            "A dictation is already recording; stop it first.".into()
        }
        Error::Refused(refusal) => format!("Refused: {refusal}."),
        Error::NotRecording => "No dictation is recording.".into(),
        Error::Unknown(id) => format!("No dictation `{id}`; see dictation.list for the ids."),
        Error::NoText => "The dictation has no text (yet).".into(),
        Error::Mic(MicProblem::NoDevice) => {
            "No microphone: connect one or choose an input device in the system's sound \
             settings."
                .into()
        }
        Error::Mic(MicProblem::Failed(why)) => format!("The microphone failed: {why}."),
        Error::Mic(problem) => format!("The microphone: {problem:?}."),
        Error::Failed(why) => why.clone(),
        Error::Stopped => "Dictation is not running; turn the module on in Settings.".into(),
    }
}

/// The refusal of a start for `access`, in English for the CLI; `None` for `Go`.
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
    use crate::service::{Audio, Chunk, State};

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
            (DISCARD, Effect::Changes, false, false, false),
            (STATUS, Effect::ReadOnly, false, false, false),
            (LIST, Effect::ReadOnly, false, false, false),
            (GET, Effect::ReadOnly, false, true, false),
            (COPY, Effect::Changes, false, false, false),
            (PASTE, Effect::Changes, false, false, false),
            (RETRY, Effect::Changes, false, false, false),
            (DELETE, Effect::Destructive, false, false, false),
            (MODEL_DOWNLOAD, Effect::Changes, false, false, true),
            (MODEL_CANCEL, Effect::Changes, false, false, false),
        ]
        .map(|(name, effect, user, reads, open)| (name.to_string(), effect, user, reads, open));
        assert_eq!(table, want);
        for spec in specs() {
            assert!(spec.name.starts_with("dictation."), "{}", spec.name);
            assert!(spec.rules.gates.is_empty(), "{}", spec.name);
            if spec.effect != Effect::ReadOnly {
                assert_eq!(spec.rules.log, Some(LogArgs::All), "{}", spec.name);
            }
        }
    }

    #[test]
    fn agents_are_never_offered_a_start_but_every_other_command() {
        let settings = toolcrab_core::Settings::default();
        let offered: Vec<String> = specs()
            .into_iter()
            .filter(|spec| spec.offered_to_agents(&settings))
            .map(|spec| spec.name)
            .collect();
        assert!(!offered.iter().any(|name| name == TOGGLE || name == START));
        assert_eq!(offered.len(), specs().len() - 2);
    }

    #[test]
    fn get_takes_the_id_by_another_name_than_the_clipboards_entry() {
        // A reads_content command with an `entry` would be matched against the clipboard.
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
            model: Some("small-q5_1".into()),
            app: None,
            labels: Vec::new(),
            audio: Audio::Kept,
            gaps: Vec::new(),
            error: None,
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
        };
        for answer in [status(&snapshot, None), list(&snapshot)] {
            let text = answer.to_string();
            assert!(
                !text.contains("secret") && !text.contains("chunk words"),
                "{text}"
            );
        }
        let listed = &list(&snapshot)["dictations"][0];
        assert_eq!(listed["has_text"], true);
        assert_eq!(listed["chunks"], 1);
        assert_eq!(listed["state"], "done");
        let status = status(&snapshot, Some(Duration::from_millis(2_999)));
        assert_eq!(status["recording_seconds"], 2);
        assert_eq!(
            status["model"],
            json!({ "state": "ready", "id": "small-q5_1" })
        );
        assert_eq!(status["microphone"]["problem"], "failed");
        let got = text(&snapshot, "20261126-101500-1a2b").unwrap();
        assert_eq!(got["text"], "the secret words");
        let missing = text(&snapshot, "nope").unwrap_err();
        assert!(missing.contains("nope") && missing.contains("dictation.list"));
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
            Error::Failed("disk".into()),
            Error::Stopped,
        ];
        for error in errors {
            let reason = reason(&error);
            assert!(reason.ends_with('.') || reason == "disk", "{reason}");
            assert!(reason.chars().next().unwrap().is_uppercase() || reason == "disk");
        }
        assert!(reason(&Error::Mic(MicProblem::Failed("gone".into()))).contains("gone"));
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
}
