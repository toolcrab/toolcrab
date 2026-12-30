//! The catalog of speech models, which ones are installed, and which one suits this machine.

use std::path::Path;

use toolcrab_fetch::set::present;

/// A downloadable model file.
pub use toolcrab_fetch::Model;

/// The id of the default Whisper model.
pub const TURBO_Q5: &str = "turbo-q5_0";
/// The id of the Whisper model for machines without a fast GPU.
pub const SMALL_Q5: &str = "small-q5_1";

/// The Whisper models.
pub const MODELS: [Model; 3] = [
    Model {
        id: TURBO_Q5,
        file: "ggml-large-v3-turbo-q5_0.bin",
        bytes: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo-q5_0.bin",
    },
    Model {
        id: "turbo",
        file: "ggml-large-v3-turbo.bin",
        bytes: 1_624_555_275,
        sha256: "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo.bin",
    },
    Model {
        id: SMALL_Q5,
        file: "ggml-small-q5_1.bin",
        bytes: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small-q5_1.bin",
    },
];

/// The Silero speech detector.
pub const VAD: Model = Model {
    id: "silero-v5.1.2",
    file: "ggml-silero-v5.1.2.bin",
    bytes: 885_098,
    sha256: "29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf",
    url: "https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v5.1.2.bin",
};

/// The models of [`MODELS`] and [`VAD`] whose file is in `dir` with exactly the catalog size.
pub fn installed(dir: &Path) -> Vec<&'static Model> {
    MODELS
        .iter()
        .chain([&VAD])
        .filter(|m| present(dir, &[m.fetch_file()]))
        .collect()
}

/// What [`suggest`] knows about the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    /// Physical memory in bytes.
    pub memory: u64,
    /// Logical CPU cores.
    pub cores: usize,
    pub apple_silicon: bool,
}

/// The model [`suggest`] offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suggestion {
    /// The model id to use.
    Use(&'static str),
    /// A lighter model id, less accurate.
    Light(&'static str),
    /// Dictation would be too slow here.
    NotRecommended,
}

const GIB: u64 = 1 << 30;
/// Memory from which Apple silicon gets [`TURBO_Q5`].
pub const TURBO_MIN_MEMORY: u64 = 8 * GIB;
/// Memory from which other machines get [`SMALL_Q5`].
pub const LIGHT_MIN_MEMORY: u64 = 4 * GIB;
/// Cores from which other machines get [`SMALL_Q5`].
pub const LIGHT_MIN_CORES: usize = 4;

/// The model for a machine. Our own table: turbo is fast only with Metal; on a CPU small runs
/// near real time where turbo is several times slower.
pub fn suggest(facts: &Facts) -> Suggestion {
    if facts.apple_silicon && facts.memory >= TURBO_MIN_MEMORY {
        Suggestion::Use(TURBO_Q5)
    } else if facts.cores >= LIGHT_MIN_CORES && facts.memory >= LIGHT_MIN_MEMORY {
        Suggestion::Light(SMALL_Q5)
    } else {
        Suggestion::NotRecommended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(memory: u64, cores: usize, apple_silicon: bool) -> Facts {
        Facts {
            memory,
            cores,
            apple_silicon,
        }
    }

    #[test]
    fn apple_silicon_gets_turbo_from_eight_gib() {
        assert_eq!(
            suggest(&facts(TURBO_MIN_MEMORY, 8, true)),
            Suggestion::Use(TURBO_Q5)
        );
        assert_eq!(
            suggest(&facts(64 * GIB, 1, true)),
            Suggestion::Use(TURBO_Q5)
        );
        assert_eq!(
            suggest(&facts(TURBO_MIN_MEMORY - 1, 8, true)),
            Suggestion::Light(SMALL_Q5)
        );
    }

    #[test]
    fn other_machines_get_small_from_four_cores_and_four_gib() {
        let light = Suggestion::Light(SMALL_Q5);
        assert_eq!(
            suggest(&facts(LIGHT_MIN_MEMORY, LIGHT_MIN_CORES, false)),
            light
        );
        assert_eq!(suggest(&facts(64 * GIB, 32, false)), light);
        assert_eq!(
            suggest(&facts(LIGHT_MIN_MEMORY - 1, LIGHT_MIN_CORES, false)),
            Suggestion::NotRecommended
        );
        assert_eq!(
            suggest(&facts(LIGHT_MIN_MEMORY, LIGHT_MIN_CORES - 1, false)),
            Suggestion::NotRecommended
        );
    }

    #[test]
    fn small_apple_silicon_follows_the_general_rule() {
        assert_eq!(
            suggest(&facts(LIGHT_MIN_MEMORY, LIGHT_MIN_CORES, true)),
            Suggestion::Light(SMALL_Q5)
        );
        assert_eq!(
            suggest(&facts(LIGHT_MIN_MEMORY - 1, 8, true)),
            Suggestion::NotRecommended
        );
        assert_eq!(
            suggest(&facts(TURBO_MIN_MEMORY - 1, LIGHT_MIN_CORES - 1, true)),
            Suggestion::NotRecommended
        );
        assert_eq!(suggest(&facts(0, 0, false)), Suggestion::NotRecommended);
    }

    #[test]
    fn catalog_entries_are_consistent() {
        let all: Vec<&Model> = MODELS.iter().chain([&VAD]).collect();
        for (i, m) in all.iter().enumerate() {
            assert_eq!(m.sha256.len(), 64, "{}", m.id);
            assert!(
                m.sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            );
            assert!(
                m.url.starts_with("https://") && m.url.ends_with(m.file),
                "{}",
                m.id
            );
            let commit = m
                .url
                .split("/resolve/")
                .nth(1)
                .unwrap()
                .split('/')
                .next()
                .unwrap();
            assert_eq!(commit.len(), 40, "{}", m.id);
            assert!(
                commit
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            );
            assert!(all[..i].iter().all(|o| o.id != m.id && o.file != m.file));
        }
        assert!(MODELS.iter().any(|m| m.id == TURBO_Q5));
        assert!(MODELS.iter().any(|m| m.id == SMALL_Q5));
    }

    #[test]
    fn installed_needs_the_exact_size() {
        let dir =
            std::env::temp_dir().join(format!("toolcrab-speech-models-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(installed(&dir).is_empty());
        let write = |len: u64| {
            let f = std::fs::File::create(dir.join(VAD.file)).unwrap();
            f.set_len(len).unwrap();
        };
        write(VAD.bytes - 1);
        assert!(installed(&dir).is_empty());
        write(VAD.bytes);
        assert_eq!(installed(&dir), [&VAD]);
        write(VAD.bytes + 1);
        assert!(installed(&dir).is_empty());
        std::fs::create_dir(dir.join(MODELS[2].file)).unwrap();
        assert!(installed(&dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(installed(&dir).is_empty());
    }

    #[test]
    #[ignore = "downloads the Silero model from Hugging Face"]
    fn download_vad_real() {
        use std::cell::RefCell;
        use std::io::Read;
        use std::sync::atomic::AtomicBool;

        use toolcrab_fetch::{Http, UreqHttp};

        use crate::wav::tests::TempDir;

        let http = UreqHttp::new();
        let tail = 800_000;
        let mut response = http.get(VAD.url, Some(tail)).unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(response.range_start, Some(tail));
        assert_eq!(response.total, Some(VAD.bytes));
        let mut rest = Vec::new();
        response.body.read_to_end(&mut rest).unwrap();
        assert_eq!(rest.len() as u64, VAD.bytes - tail);

        let dir = TempDir::new("dl-real");
        let seen = RefCell::new(Vec::new());
        let path = toolcrab_fetch::download(
            &VAD.fetch_file(),
            &dir.0,
            &http,
            &AtomicBool::new(false),
            &|done, total| seen.borrow_mut().push((done, total)),
        )
        .unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), VAD.bytes);
        assert_eq!(installed(&dir.0), [&VAD]);
        println!(
            "installed {} ({} bytes), progress {:?}",
            path.display(),
            VAD.bytes,
            seen.borrow()
        );
    }
}
