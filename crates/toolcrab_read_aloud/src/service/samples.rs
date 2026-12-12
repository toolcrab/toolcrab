//! The audio of the app's samples (`Source::Sample`) kept on disk, so a voice's sample plays
//! without the model: one wav per unit voiced, in `SAMPLES_DIR` of the model's folder, named by
//! the sha256 of everything that changes the unit's sound (`Key::name`), so a name tells nothing
//! else. A file that does not read whole counts as missing.

use std::collections::HashSet;
use std::io;
use std::path::Path;

use sha2::{Digest, Sha256};
use toolcrab_platform::owner_only::write_atomically;
use toolcrab_speech::wav;
use toolcrab_tts::SAMPLE_RATE;
use toolcrab_tts::models::ModelSet;
use toolcrab_tts::tier::T_SHIFT;
use toolcrab_tts::voices::Voice;

/// The folder in the model's folder the samples' audio is kept in.
pub(super) const SAMPLES_DIR: &str = "samples";
/// Changed when the audio kept or the key's layout changes, so older files are never read.
const LAYOUT: &[u8] = b"toolcrab-sample-1";
/// The suffix `write_atomically` gives a file while it is written.
const TEMP: &str = ".tmp";

/// Everything one unit of a sample is voiced from, but the schedule every unit has ([`T_SHIFT`]).
pub(super) struct Key<'a> {
    /// The app's version: an update may voice the same unit otherwise.
    pub app: &'a str,
    pub set: &'static ModelSet,
    pub voice: &'static Voice,
    pub text: &'a str,
    pub duration: Option<f64>,
    pub steps: u32,
    pub seed: u64,
}

impl Key<'_> {
    /// The file name of the unit's audio: the sha256 of the key and [`T_SHIFT`] in lowercase hex,
    /// then `.wav`.
    pub fn name(&self) -> String {
        self.name_with(T_SHIFT)
    }

    fn name_with(&self, t_shift: f32) -> String {
        let mut hash = Sha256::new();
        let mut field = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        field(LAYOUT);
        field(self.app.as_bytes());
        field(self.set.model.sha256.as_bytes());
        field(self.set.codec.sha256.as_bytes());
        field(self.voice.id.as_bytes());
        field(self.voice.rvq);
        field(self.voice.text.as_bytes());
        field(self.text.as_bytes());
        match self.duration {
            Some(seconds) => field(&seconds.to_bits().to_le_bytes()),
            None => field(&[]),
        }
        field(&self.steps.to_le_bytes());
        field(&t_shift.to_bits().to_le_bytes());
        field(&self.seed.to_le_bytes());
        field(&SAMPLE_RATE.to_le_bytes());
        let hex: String = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("{hex}.wav")
    }
}

/// The audio of `name` in `dir`; `None` when it is missing, empty or does not read whole.
pub(super) fn load(dir: &Path, name: &str) -> Option<Vec<i16>> {
    wav::read_pcm(&dir.join(name), SAMPLE_RATE)
        .ok()
        .filter(|samples| !samples.is_empty())
}

/// Keeps `samples` as `name` in `dir` (`write_atomically`), made when missing; false, with
/// nothing written, when the folder `dir` is in is gone (the model was deleted).
pub(super) fn store(dir: &Path, name: &str, samples: &[i16]) -> io::Result<bool> {
    if !dir.parent().is_some_and(Path::is_dir) {
        return Ok(false);
    }
    let bytes = wav::encode_pcm(SAMPLE_RATE, samples)?;
    write_atomically(&dir.join(name), &bytes).map_err(|error| {
        let kind = error.downcast_ref::<io::Error>().map(io::Error::kind);
        io::Error::from(kind.unwrap_or(io::ErrorKind::Other))
    })?;
    Ok(true)
}

/// Removes every file of `dir` not named in `keep`, but a file being written; a folder missing
/// is nothing to do.
pub(super) fn keep_only(dir: &Path, keep: &HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let kept = entry
            .file_name()
            .to_str()
            .is_some_and(|name| keep.contains(name) || name.ends_with(TEMP));
        if !kept && let Err(error) = std::fs::remove_file(entry.path()) {
            log::warn!(
                "read aloud: cannot remove a sample's old audio: {}",
                error.kind()
            );
        }
    }
}

/// Removes `dir` with all it holds; a folder missing is nothing to do.
pub(super) fn forget(dir: &Path) {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => log::warn!(
            "read aloud: cannot remove the samples' audio: {}",
            error.kind()
        ),
    }
}

#[cfg(test)]
mod tests {
    use toolcrab_tts::Quant;
    use toolcrab_tts::voices::voice;

    use super::*;
    use crate::service::tests::folder;

    fn key(text: &str) -> Key<'_> {
        Key {
            app: "1.2.3",
            set: ModelSet::of(Quant::Q8),
            voice: voice("en-f1").unwrap(),
            text,
            duration: Some(2.5),
            steps: 16,
            seed: 7,
        }
    }

    #[test]
    fn the_name_is_a_hash_that_changes_with_each_part_of_the_key() {
        let base = key("Hello!").name();
        assert_eq!(base, key("Hello!").name(), "the same key, the same name");
        let hex = base.strip_suffix(".wav").unwrap();
        assert!(hex.len() == 64 && hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        let changed = [
            Key {
                set: ModelSet::of(Quant::Q4),
                ..key("Hello!")
            },
            Key {
                voice: voice("en-m1").unwrap(),
                ..key("Hello!")
            },
            Key {
                voice: voice("de-f1").unwrap(),
                ..key("Hello!")
            },
            key("Hello"),
            key("Hello! "),
            Key {
                duration: None,
                ..key("Hello!")
            },
            Key {
                duration: Some(2.5 + f64::EPSILON * 4.0),
                ..key("Hello!")
            },
            Key {
                app: "1.2.4",
                ..key("Hello!")
            },
            Key {
                steps: 17,
                ..key("Hello!")
            },
            Key {
                seed: 8,
                ..key("Hello!")
            },
        ];
        let mut names: HashSet<String> = changed.iter().map(Key::name).collect();
        assert_eq!(names.len(), changed.len(), "each change its own name");
        assert_eq!(key("Hello!").name_with(T_SHIFT), base);
        for t_shift in [0.1, 0.02, T_SHIFT + f32::EPSILON] {
            let name = key("Hello!").name_with(t_shift);
            assert!(names.insert(name), "t_shift {t_shift} its own name");
        }
        assert!(names.insert(base), "none is the base's");
    }

    #[test]
    fn stored_audio_loads_back_and_a_broken_file_is_missing() {
        let dir = folder("samples-store").join(SAMPLES_DIR);
        assert_eq!(load(&dir, "a.wav"), None, "no folder");
        let audio = [i16::MIN, -1, 0, 1, i16::MAX];
        assert!(store(&dir, "a.wav", &audio).unwrap());
        assert_eq!(load(&dir, "a.wav").as_deref(), Some(&audio[..]));
        assert!(!dir.join("a.wav.tmp").exists(), "no temp file left");
        let whole = std::fs::read(dir.join("a.wav")).unwrap();
        let mut wrong = whole.clone();
        wrong[8..12].copy_from_slice(b"AVI ");
        let short = &whole[..whole.len() - 2];
        for (what, bytes) in [("empty", &[][..]), ("cut", short), ("wrong header", &wrong)] {
            std::fs::write(dir.join("a.wav"), bytes).unwrap();
            assert_eq!(load(&dir, "a.wav"), None, "{what}");
        }
        store(&dir, "a.wav", &[]).unwrap();
        assert_eq!(load(&dir, "a.wav"), None, "no samples");
        store(&dir, "a.wav", &audio[..1]).unwrap();
        assert_eq!(
            load(&dir, "a.wav").as_deref(),
            Some(&audio[..1]),
            "replaced"
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn nothing_is_stored_once_the_models_folder_is_gone() {
        let model = folder("samples-gone");
        std::fs::remove_dir_all(&model).unwrap();
        let dir = model.join(SAMPLES_DIR);
        assert!(!store(&dir, "a.wav", &[1, 2]).unwrap());
        assert!(!model.exists(), "nothing made");
    }

    #[test]
    fn only_the_files_kept_stay_and_forget_removes_the_folder() {
        let dir = folder("samples-keep").join(SAMPLES_DIR);
        keep_only(&dir, &HashSet::new());
        forget(&dir);
        for name in ["a.wav", "b.wav", "c.wav.tmp", "d.wav.part", "e"] {
            store(&dir, "x.wav", &[1]).unwrap();
            std::fs::rename(dir.join("x.wav"), dir.join(name)).unwrap();
        }
        keep_only(
            &dir,
            &HashSet::from(["a.wav".to_owned(), "gone.wav".to_owned()]),
        );
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["a.wav", "c.wav.tmp"], "a file being written stays");
        forget(&dir);
        assert!(!dir.exists());
        assert!(dir.parent().unwrap().exists(), "the model's folder stays");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
