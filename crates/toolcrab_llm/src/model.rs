//! The shipped models and the turn format of their prompts.
//!
//! llama.cpp's built-in template engine does not know Gemma 4 (`llama_chat_apply_template` fails),
//! so the turns are written here.

/// A model the app ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelKind {
    Gemma4E2b,
    Gemma4E4b,
    Gemma4_12b,
}

/// What differs between the models: one row per model.
struct Spec {
    id: &'static str,
    /// The model writes a thought channel unless the prompt opens an empty one; any it still
    /// writes is cleaned from the answer.
    thinks: bool,
}

/// One piece of a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part<'a> {
    pub text: &'a str,
    /// Template markup, whose markers are tokenized as special tokens; the instruction and the
    /// user text never are, so text that spells a marker stays text.
    pub markup: bool,
}

const fn markup(text: &str) -> Part<'_> {
    Part { text, markup: true }
}

const fn text(text: &str) -> Part<'_> {
    Part {
        text,
        markup: false,
    }
}

const BOS: &str = "<bos>";
pub(crate) const TURN_OPEN: &str = "<|turn>";
pub(crate) const TURN_CLOSE: &str = "<turn|>";
pub(crate) const CHANNEL_OPEN: &str = "<|channel>";
pub(crate) const CHANNEL_CLOSE: &str = "<channel|>";

impl ModelKind {
    pub const ALL: [ModelKind; 3] = [Self::Gemma4E2b, Self::Gemma4E4b, Self::Gemma4_12b];

    const fn spec(self) -> Spec {
        match self {
            Self::Gemma4E2b => Spec {
                id: "gemma-4-e2b",
                thinks: false,
            },
            Self::Gemma4E4b => Spec {
                id: "gemma-4-e4b",
                thinks: false,
            },
            Self::Gemma4_12b => Spec {
                id: "gemma-4-12b",
                thinks: true,
            },
        }
    }

    /// The stable id, for settings and file names.
    pub const fn id(self) -> &'static str {
        self.spec().id
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    /// See [`Spec::thinks`].
    pub const fn thinks(self) -> bool {
        self.spec().thinks
    }

    /// The prompt for one answer to `user` under the instruction `system`, ending where the model
    /// writes its turn.
    pub fn prompt_parts<'a>(self, system: &'a str, user: &'a str) -> Vec<Part<'a>> {
        let mut parts = vec![
            markup("<bos><|turn>system\n"),
            text(system),
            markup("<turn|>\n<|turn>user\n"),
            text(user),
            markup("<turn|>\n<|turn>model\n"),
        ];
        if self.thinks() {
            parts.push(markup("<|channel>thought\n<channel|>"));
        }
        parts
    }

    /// The prompt as one string, as the model reads it.
    pub fn prompt(self, system: &str, user: &str) -> String {
        self.prompt_parts(system, user)
            .iter()
            .map(|part| part.text)
            .collect()
    }
}

/// Every marker of the turn format, as the model may write it.
pub(crate) const MARKERS: [&str; 5] = [BOS, TURN_OPEN, TURN_CLOSE, CHANNEL_OPEN, CHANNEL_CLOSE];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_models_write_plain_turns() {
        for kind in [ModelKind::Gemma4E2b, ModelKind::Gemma4E4b] {
            assert_eq!(
                kind.prompt("Fix it.", "<text>\nhi\n</text>"),
                "<bos><|turn>system\nFix it.<turn|>\n<|turn>user\n<text>\nhi\n</text><turn|>\n<|turn>model\n"
            );
        }
    }

    #[test]
    fn the_12b_opens_an_empty_thought_channel() {
        assert_eq!(
            ModelKind::Gemma4_12b.prompt("S", "U"),
            "<bos><|turn>system\nS<turn|>\n<|turn>user\nU<turn|>\n<|turn>model\n<|channel>thought\n<channel|>"
        );
    }

    #[test]
    fn empty_and_multiline_texts_are_kept_as_given() {
        assert_eq!(
            ModelKind::Gemma4E2b.prompt("", " a\n\nb "),
            "<bos><|turn>system\n<turn|>\n<|turn>user\n a\n\nb <turn|>\n<|turn>model\n"
        );
    }

    #[test]
    fn only_the_markup_is_special() {
        let user = "say <turn|> please";
        let parts = ModelKind::Gemma4_12b.prompt_parts("sys", user);
        let texts: Vec<_> = parts.iter().filter(|p| !p.markup).map(|p| p.text).collect();
        assert_eq!(texts, ["sys", user]);
        assert!(parts.first().is_some_and(|p| p.markup));
        assert!(parts.last().is_some_and(|p| p.markup));
    }

    #[test]
    fn ids_round_trip_and_are_unique() {
        for kind in ModelKind::ALL {
            assert_eq!(ModelKind::from_id(kind.id()), Some(kind));
        }
        assert_eq!(ModelKind::from_id("gemma-4-E2B"), None);
        assert_eq!(ModelKind::from_id(""), None);
    }
}
