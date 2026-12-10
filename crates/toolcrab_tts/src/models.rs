//! The voice models: each a set of two files, the voice model and the audio tokenizer (codec)
//! it needs, downloaded, checked and removed together through `toolcrab_fetch::set`.
//! Source: `Serveurperso/OmniVoice-GGUF` on Hugging Face (GGUF of `k2-fsa/OmniVoice`), weights
//! under CC-BY-NC 4.0.

use toolcrab_fetch::File;

use crate::tier::Quant;

/// A file of the pinned Hugging Face revision.
macro_rules! hf {
    ($name:literal, $bytes:literal, $sha256:literal) => {
        File {
            name: $name,
            bytes: $bytes,
            sha256: $sha256,
            url: concat!(
                "https://huggingface.co/Serveurperso/OmniVoice-GGUF/resolve/",
                "017094167b5c9ed565a5076ac9b3b93c5ecf5c73/",
                $name
            ),
        }
    };
}

/// The Q8 model with its Q8 codec.
pub const Q8: ModelSet = ModelSet {
    id: "omnivoice-q8",
    model: hf!(
        "omnivoice-base-Q8_0.gguf",
        656_395_008,
        "2882d887921798aea13d45236556bdf8012842ab6f8cd2690943eead6289f298"
    ),
    codec: hf!(
        "omnivoice-tokenizer-Q8_0.gguf",
        288_889_600,
        "75204fa566a8e30984e7a1066da6557184c9fd099c8f1bc0cb5b9415edfec255"
    ),
};

/// The Q4 model with its Q4 codec; the shipped voices (encoded with the Q8 codec) give the same
/// audio with it as with the Q8 codec.
pub const Q4: ModelSet = ModelSet {
    id: "omnivoice-q4",
    model: hf!(
        "omnivoice-base-Q4_K_M.gguf",
        407_485_216,
        "4836ba5affcb83c04d08b3e96b6e48ac839947ee3864188739807b68e0e159c6"
    ),
    codec: hf!(
        "omnivoice-tokenizer-Q4_K_M.gguf",
        252_474_112,
        "988fc32bc699bce361c44e9af8383be9811960441f293eb5ab4ec6bf6386378d"
    ),
};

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

    /// The set of a quantisation.
    pub fn of(quant: Quant) -> &'static ModelSet {
        match quant {
            Quant::Q8 => &Q8,
            Quant::Q4 => &Q4,
        }
    }

    /// Bytes to download for the whole set.
    pub fn bytes(&self) -> u64 {
        self.model.bytes + self.codec.bytes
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

    const PREFIX: &str = "https://huggingface.co/Serveurperso/OmniVoice-GGUF/resolve/017094167b5c9ed565a5076ac9b3b93c5ecf5c73/";

    #[test]
    fn each_quant_has_its_set() {
        assert_eq!(ModelSet::of(Quant::Q8), &Q8);
        assert_eq!(ModelSet::of(Quant::Q4), &Q4);
        assert_eq!((Q8.id, Q4.id), ("omnivoice-q8", "omnivoice-q4"));
        assert_eq!(
            [Q8.model.name, Q8.codec.name, Q4.model.name, Q4.codec.name],
            [
                "omnivoice-base-Q8_0.gguf",
                "omnivoice-tokenizer-Q8_0.gguf",
                "omnivoice-base-Q4_K_M.gguf",
                "omnivoice-tokenizer-Q4_K_M.gguf",
            ]
        );
    }

    #[test]
    fn download_sizes_per_set() {
        assert_eq!(Q8.bytes(), 945_284_608);
        assert_eq!(Q4.bytes(), 659_959_328);
        assert_eq!(SET.bytes(), 10);
    }

    #[test]
    fn real_files_are_pinned_and_well_formed() {
        for set in [Q8, Q4] {
            assert_ne!(set.model.name, set.codec.name, "{}", set.id);
            for file in set.files() {
                assert_eq!(file.url, format!("{PREFIX}{}", file.name));
                assert!(!file.url.contains("/main/"), "{}", file.url);
                assert_eq!(file.sha256.len(), 64, "{}", file.name);
                assert!(
                    file.sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                    "{}",
                    file.name
                );
                assert!(file.name.ends_with(".gguf") && !file.name.contains('/'));
            }
        }
        let hashes: std::collections::HashSet<_> = [Q8, Q4]
            .iter()
            .flat_map(|s| s.files())
            .map(|f| f.sha256)
            .collect();
        assert_eq!(hashes.len(), 4);
    }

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
