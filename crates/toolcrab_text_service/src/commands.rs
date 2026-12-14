//! What the commands over the text model share, whichever feature declares them: the model ids
//! for the CLI and agents, the parsing of an `id` argument, and the JSON of the models' status.

use serde_json::{Value, json};
use toolcrab_fetch::set::ModelState;
use toolcrab_llm::ModelKind;

use crate::catalog::text_model;
use crate::service::TextModels;

/// The ids of the text models, for the CLI and agents.
pub fn text_model_ids() -> String {
    ModelKind::ALL.map(ModelKind::id).join(", ")
}

/// The text model `id` names; `None` for an empty one.
pub fn text_kind(id: &str) -> Result<Option<ModelKind>, String> {
    if id.is_empty() {
        return Ok(None);
    }
    ModelKind::from_id(id)
        .map(Some)
        .ok_or_else(|| format!("No text model `{id}`; the ids are {}.", text_model_ids()))
}

/// A model's files as JSON: `state` (missing, downloading with `done_bytes` and `total_bytes`,
/// ready, failed with `reason`).
pub fn model_state_word(state: &ModelState) -> Value {
    match state {
        ModelState::Missing => json!({ "state": "missing" }),
        ModelState::Downloading { done, total } => {
            json!({ "state": "downloading", "done_bytes": done, "total_bytes": total })
        }
        ModelState::Ready => json!({ "state": "ready" }),
        ModelState::Failed(why) => json!({ "state": "failed", "reason": why.detail }),
    }
}

/// The chosen and the advised model, and each model's file and whether it is in memory.
pub fn text_model_status(text: &TextModels) -> Value {
    let models: Vec<Value> = text
        .models
        .iter()
        .map(|model| {
            let mut word = model_state_word(&model.state);
            word["id"] = json!(model.kind.id());
            word["bytes"] = json!(text_model(model.kind).file.bytes);
            word["in_memory"] = json!(text.loaded == Some(model.kind));
            word
        })
        .collect();
    json!({
        "chosen": text.chosen.id(),
        "advised": text.advised.map(ModelKind::id),
        "models": models,
    })
}
