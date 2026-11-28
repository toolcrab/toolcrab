//! The text models of the text actions: their files, which one suits the machine, and how long
//! one stays in memory after use.

use toolcrab_llm::ModelKind;
use toolcrab_speech::models::Model;

/// The subfolder of the models folder that holds the text models.
pub const TEXT_DIR: &str = "text";

const GIB: u64 = 1 << 30;
/// Memory from which `ModelKind::Gemma4E4b` is advised; below it, `ModelKind::Gemma4E2b`.
pub const E4B_MIN_MEMORY: u64 = 8 * GIB;
/// Memory from which `ModelKind::Gemma4_12b` is offered, as the better quality.
pub const LARGE_MIN_MEMORY: u64 = 16 * GIB;

/// A text model the app offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextModel {
    pub kind: ModelKind,
    /// The model's own name; not translated.
    pub name: &'static str,
    /// The file to download, its `id` the kind's id.
    pub file: Model,
    /// The machine memory from which it is offered or advised.
    pub memory: u64,
}

/// The text models, smallest first. Gemma 4, Q4_K_M, from unsloth's GGUF builds, each URL pinned
/// to the commit whose file has `bytes` and `sha256`.
pub const TEXT_MODELS: [TextModel; 3] = [
    TextModel {
        kind: ModelKind::Gemma4E2b,
        name: "Gemma 4 E2B",
        file: Model {
            id: ModelKind::Gemma4E2b.id(),
            file: "gemma-4-E2B-it-Q4_K_M.gguf",
            bytes: 3_106_738_272,
            sha256: "740185b21d22ceb83a11c3aa62ad5842ef32c70f6096d756bbee85a1e4ec34b8",
            url: "https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/resolve/0314792d7f1f7e229411f620751375812bb9faf2/gemma-4-E2B-it-Q4_K_M.gguf",
        },
        memory: 0,
    },
    TextModel {
        kind: ModelKind::Gemma4E4b,
        name: "Gemma 4 E4B",
        file: Model {
            id: ModelKind::Gemma4E4b.id(),
            file: "gemma-4-E4B-it-Q4_K_M.gguf",
            bytes: 4_977_171_584,
            sha256: "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87",
            url: "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/bfc15c382204943c3a8fff0c750b94ae2364d7a3/gemma-4-E4B-it-Q4_K_M.gguf",
        },
        memory: E4B_MIN_MEMORY,
    },
    TextModel {
        kind: ModelKind::Gemma4_12b,
        name: "Gemma 4 12B",
        file: Model {
            id: ModelKind::Gemma4_12b.id(),
            file: "gemma-4-12b-it-Q4_K_M.gguf",
            bytes: 7_121_861_440,
            sha256: "0a270ec9fe6b34f4a0d33992b6135117b484ebc4766ab76b51d4ae8c457e4c42",
            url: "https://huggingface.co/unsloth/gemma-4-12b-it-GGUF/resolve/fc034cfff751157913579611efad8462ac1be606/gemma-4-12b-it-Q4_K_M.gguf",
        },
        memory: LARGE_MIN_MEMORY,
    },
];

/// The default text model.
pub const DEFAULT_TEXT_MODEL: ModelKind = ModelKind::Gemma4E4b;

/// The catalogue entry of `kind`.
pub fn text_model(kind: ModelKind) -> &'static TextModel {
    TEXT_MODELS
        .iter()
        .find(|model| model.kind == kind)
        .expect("every kind is in the catalogue")
}

/// The model for a machine with `memory` bytes: E2B below `E4B_MIN_MEMORY`, else E4B. The 12B is
/// never advised, only offered (`offered`).
pub fn advised(memory: u64) -> ModelKind {
    if memory >= E4B_MIN_MEMORY {
        ModelKind::Gemma4E4b
    } else {
        ModelKind::Gemma4E2b
    }
}

/// Whether a machine with `memory` bytes is offered `kind`: the 12B from `LARGE_MIN_MEMORY`, the
/// others always. Unknown memory gets the 12B not offered.
pub fn offered(kind: ModelKind, memory: Option<u64>) -> bool {
    kind != ModelKind::Gemma4_12b || memory.is_some_and(|memory| memory >= LARGE_MIN_MEMORY)
}

/// How long the text model stays in memory after an answer (`text_model_keep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Keep {
    /// Unloaded after each answer.
    AtOnce,
    /// Unloaded once `IDLE_MS` passed without an answer.
    #[default]
    FiveMinutes,
    /// Kept while the app runs.
    WhileRunning,
}

/// The idle time of `Keep::FiveMinutes`.
pub const IDLE_MS: u64 = 5 * 60 * 1000;

impl Keep {
    pub const ALL: [Keep; 3] = [Self::AtOnce, Self::FiveMinutes, Self::WhileRunning];

    pub fn as_config(self) -> &'static str {
        match self {
            Self::AtOnce => "at_once",
            Self::FiveMinutes => "five_minutes",
            Self::WhileRunning => "while_running",
        }
    }

    pub fn from_config(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|keep| keep.as_config() == word)
    }

    /// The idle time after which the model is unloaded; `None` for never.
    pub fn idle_ms(self) -> Option<u64> {
        match self {
            Self::AtOnce => Some(0),
            Self::FiveMinutes => Some(IDLE_MS),
            Self::WhileRunning => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_advice_switches_to_e4b_at_eight_gib() {
        assert_eq!(advised(0), ModelKind::Gemma4E2b);
        assert_eq!(advised(4 * GIB), ModelKind::Gemma4E2b);
        assert_eq!(advised(E4B_MIN_MEMORY - 1), ModelKind::Gemma4E2b);
        assert_eq!(advised(E4B_MIN_MEMORY), ModelKind::Gemma4E4b);
        assert_eq!(advised(LARGE_MIN_MEMORY), ModelKind::Gemma4E4b, "12B never");
        assert_eq!(advised(u64::MAX), ModelKind::Gemma4E4b);
    }

    #[test]
    fn the_12b_is_offered_from_sixteen_gib_and_the_others_always() {
        for memory in [None, Some(0), Some(LARGE_MIN_MEMORY - 1)] {
            assert!(!offered(ModelKind::Gemma4_12b, memory), "{memory:?}");
            assert!(offered(ModelKind::Gemma4E2b, memory));
            assert!(offered(ModelKind::Gemma4E4b, memory));
        }
        assert!(offered(ModelKind::Gemma4_12b, Some(LARGE_MIN_MEMORY)));
        assert!(offered(ModelKind::Gemma4_12b, Some(u64::MAX)));
    }

    #[test]
    fn the_catalogue_has_every_kind_once_with_a_checked_file() {
        assert_eq!(TEXT_MODELS.map(|m| m.kind), ModelKind::ALL);
        for (i, model) in TEXT_MODELS.iter().enumerate() {
            assert_eq!(text_model(model.kind), model);
            assert_eq!(model.file.id, model.kind.id());
            assert_eq!(model.file.sha256.len(), 64, "{}", model.name);
            assert!(
                model
                    .file
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            );
            assert!(
                model.file.url.starts_with("https://") && model.file.url.ends_with(model.file.file)
            );
            let commit = model.file.url.rsplit('/').nth(1).unwrap();
            assert!(
                commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()),
                "pinned to a commit, not a branch: {}",
                model.file.url
            );
            assert!(model.file.file.ends_with(".gguf"));
            assert!(
                TEXT_MODELS[..i]
                    .iter()
                    .all(|o| o.file.file != model.file.file)
            );
            assert!(
                TEXT_MODELS[..i]
                    .iter()
                    .all(|o| o.file.bytes < model.file.bytes && o.memory <= model.memory),
                "smallest first"
            );
        }
        assert_eq!(text_model(DEFAULT_TEXT_MODEL).memory, E4B_MIN_MEMORY);
    }

    #[test]
    fn keep_words_round_trip_and_unknown_words_are_none() {
        for keep in Keep::ALL {
            assert_eq!(Keep::from_config(keep.as_config()), Some(keep));
        }
        assert_eq!(Keep::from_config(""), None);
        assert_eq!(Keep::from_config("Five_Minutes"), None);
        assert_eq!(Keep::default(), Keep::FiveMinutes);
        assert_eq!(Keep::AtOnce.idle_ms(), Some(0));
        assert_eq!(Keep::FiveMinutes.idle_ms(), Some(300_000));
        assert_eq!(Keep::WhileRunning.idle_ms(), None);
    }
}
