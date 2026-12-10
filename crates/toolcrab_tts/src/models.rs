//! The voice models: each a set of two files, the voice model and the audio tokenizer (codec)
//! it needs, downloaded, checked and removed together through `toolcrab_fetch::set`.

use toolcrab_fetch::File;

/// A voice model the app offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSet {
    pub id: &'static str,
    /// The voice model, the helper's `model` (for example `omnivoice-base-Q8_0.gguf`).
    pub model: File<'static>,
    /// The audio tokenizer, the helper's `codec` (for example `omnivoice-tokenizer-Q8_0.gguf`).
    pub codec: File<'static>,
}

impl ModelSet {
    /// Both files in download order: the model, then the codec.
    pub fn files(&self) -> [File<'static>; 2] {
        [self.model, self.codec]
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use toolcrab_fetch::set::{present, remove};

    use super::*;

    const SET: ModelSet = ModelSet {
        id: "fake-q8",
        model: File {
            name: "fake-model.gguf",
            bytes: 7,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            url: "https://files.test/fake-model.gguf",
        },
        codec: File {
            name: "fake-codec.gguf",
            bytes: 3,
            sha256: "1111111111111111111111111111111111111111111111111111111111111111",
            url: "https://files.test/fake-codec.gguf",
        },
    };

    #[test]
    fn a_set_is_its_model_then_its_codec_and_present_only_with_both() {
        assert_eq!(SET.files(), [SET.model, SET.codec]);
        let dir = std::env::temp_dir().join(format!("toolcrab-tts-models-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(!present(&dir, &SET.files()), "none");
        fs::write(dir.join(SET.model.name), [0; 7]).unwrap();
        assert!(!present(&dir, &SET.files()), "the codec missing");
        fs::write(dir.join(SET.codec.name), [0; 2]).unwrap();
        assert!(!present(&dir, &SET.files()), "the codec short");
        fs::write(dir.join(SET.codec.name), [0; 3]).unwrap();
        assert!(present(&dir, &SET.files()), "both");
        assert!(remove(&dir, &SET.files()).unwrap());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "both removed");
        fs::remove_dir_all(&dir).unwrap();
    }
}
