//! The reference voices the app ships: a fixed set per reading language, each a pre-encoded
//! `.rvq` (made with `omnivoice-tokenizer-Q8_0.gguf`) and the exact text spoken in it, embedded
//! from `voices/<language>/<id>.{rvq,txt}`, with its recorded sample (`<id>.ogg`, made by
//! `scripts/record-voice-samples.sh`). No display names here.

use std::fs;
use std::io;
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::engine;
use crate::prepare::Language;

/// What a voice sounds like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceKind {
    Female,
    Male,
    Child,
    Teenager,
    ElderlyMale,
    ElderlyFemale,
    VeryLowMale,
    VeryHighFemale,
}

/// A voice of the set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Voice {
    /// Stable, for settings: `<language>-<f1..f4|m1..m4|child|teen|mold|fold|mlow|fhigh>`.
    pub id: &'static str,
    pub language: Language,
    pub kind: VoiceKind,
    /// 1..=4 for the female and male voices; `None` for the others.
    pub number: Option<u8>,
    /// The `.rvq` bytes.
    pub rvq: &'static [u8],
    /// What is spoken in the reference, the engine's `voice_text`; no trailing whitespace.
    pub text: &'static str,
    /// The voice reading its language's sample (`toolcrab_read_aloud_service`), recorded with
    /// the model: a chained Ogg Vorbis, one logical stream per unit of the sample, stereo with
    /// both channels equal, at [`crate::SAMPLE_RATE`].
    pub sample: &'static [u8],
}

macro_rules! voice {
    ($language:ident, $dir:literal, $name:literal, $kind:ident, $number:expr) => {
        Voice {
            id: concat!($dir, "-", $name),
            language: Language::$language,
            kind: VoiceKind::$kind,
            number: $number,
            rvq: include_bytes!(concat!("../voices/", $dir, "/", $dir, "-", $name, ".rvq")),
            text: include_str!(concat!("../voices/", $dir, "/", $dir, "-", $name, ".txt"))
                .trim_ascii_end(),
            sample: include_bytes!(concat!("../voices/", $dir, "/", $dir, "-", $name, ".ogg")),
        }
    };
}

/// The eight female and male voices of a language, then the listed extra voices in the given
/// order.
macro_rules! language {
    ($language:ident, $dir:literal, [$($name:literal $kind:ident),*]) => {
        [
            voice!($language, $dir, "f1", Female, Some(1)),
            voice!($language, $dir, "f2", Female, Some(2)),
            voice!($language, $dir, "f3", Female, Some(3)),
            voice!($language, $dir, "f4", Female, Some(4)),
            voice!($language, $dir, "m1", Male, Some(1)),
            voice!($language, $dir, "m2", Male, Some(2)),
            voice!($language, $dir, "m3", Male, Some(3)),
            voice!($language, $dir, "m4", Male, Some(4)),
            $(voice!($language, $dir, $name, $kind, None)),*
        ]
    };
}

static RU: [Voice; 13] = language!(Ru, "ru", ["child" Child, "teen" Teenager, "mold" ElderlyMale, "fold" ElderlyFemale, "fhigh" VeryHighFemale]);
static UK: [Voice; 14] = language!(Uk, "uk", ["child" Child, "teen" Teenager, "mold" ElderlyMale, "fold" ElderlyFemale, "mlow" VeryLowMale, "fhigh" VeryHighFemale]);
static EN: [Voice; 12] =
    language!(En, "en", ["child" Child, "teen" Teenager, "mold" ElderlyMale, "fold" ElderlyFemale]);
static DE: [Voice; 13] = language!(De, "de", ["child" Child, "teen" Teenager, "mold" ElderlyMale, "fold" ElderlyFemale, "fhigh" VeryHighFemale]);
static ES: [Voice; 13] = language!(Es, "es", ["child" Child, "teen" Teenager, "mold" ElderlyMale, "fold" ElderlyFemale, "fhigh" VeryHighFemale]);
static FR: [Voice; 13] = language!(Fr, "fr", ["child" Child, "teen" Teenager, "mold" ElderlyMale, "fold" ElderlyFemale, "fhigh" VeryHighFemale]);
static IT: [Voice; 12] =
    language!(It, "it", ["child" Child, "teen" Teenager, "mold" ElderlyMale, "fold" ElderlyFemale]);
static PT: [Voice; 12] =
    language!(Pt, "pt", ["child" Child, "teen" Teenager, "mold" ElderlyMale, "fold" ElderlyFemale]);

/// The voices of `language` in display order: female 1–4, male 1–4, then child, teenager,
/// elderly male, elderly female, very low male, very high female (those it has). Empty for a
/// language without voices (Tr, Ja, Other).
pub fn voices(language: Language) -> &'static [Voice] {
    match language {
        Language::Ru => &RU,
        Language::Uk => &UK,
        Language::En => &EN,
        Language::De => &DE,
        Language::Es => &ES,
        Language::Fr => &FR,
        Language::It => &IT,
        Language::Pt => &PT,
        Language::Tr | Language::Ja | Language::Other => &[],
    }
}

fn all() -> impl Iterator<Item = &'static Voice> {
    [&RU[..], &UK, &EN, &DE, &ES, &FR, &IT, &PT]
        .into_iter()
        .flatten()
}

/// The voice with this id.
pub fn voice(id: &str) -> Option<&'static Voice> {
    all().find(|v| v.id == id)
}

/// The voice `language` is read in unless the user chose another: its first female voice;
/// `None` for a language without voices.
pub fn recommended_voice(language: Language) -> Option<&'static Voice> {
    voices(language).first()
}

impl Voice {
    /// Writes the `.rvq` into `dir` (created if missing) as `<id>.rvq` unless that file already
    /// holds exactly these bytes, and returns the engine's voice for a request. Safe for several
    /// writers at once (threads or processes), atomically (temporary file + rename, none left
    /// behind); `Ok` whenever `<id>.rvq` holds these bytes on return.
    pub fn write_to(&self, dir: &Path) -> io::Result<engine::Voice> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = dir.join(format!("{}.rvq", self.id));
        let is_right = || fs::read(&path).ok().as_deref() == Some(self.rvq);
        if !is_right() {
            fs::create_dir_all(dir)?;
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let partial = dir.join(format!("{}.rvq.{}-{n}.partial", self.id, process::id()));
            if let Err(e) = fs::write(&partial, self.rvq).and_then(|()| fs::rename(&partial, &path))
            {
                let _ = fs::remove_file(&partial);
                // Another writer may have put the bytes in place (Windows refuses renaming over an open file).
                if !is_right() {
                    return Err(e);
                }
            }
        }
        Ok(engine::Voice {
            path,
            text: self.text.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::engine::FRAME_RATE;

    const LANGUAGES: [(Language, &str, usize); 8] = [
        (Language::Ru, "ru", 13),
        (Language::Uk, "uk", 14),
        (Language::En, "en", 12),
        (Language::De, "de", 13),
        (Language::Es, "es", 13),
        (Language::Fr, "fr", 13),
        (Language::It, "it", 12),
        (Language::Pt, "pt", 12),
    ];

    /// The helper's `.rvq`: 8 codebooks of 11-bit codes, LSB-first, no header.
    const CODEBOOKS: usize = 8;
    const CODE_BITS: usize = 11;
    const CODEBOOK_SIZE: u32 = 1024;

    fn codes(rvq: &[u8]) -> Vec<u32> {
        let (mut acc, mut bits, mut out) = (0u64, 0, Vec::new());
        for &byte in rvq {
            acc |= u64::from(byte) << bits;
            bits += 8;
            while bits >= CODE_BITS {
                out.push((acc & ((1 << CODE_BITS) - 1)) as u32);
                acc >>= CODE_BITS;
                bits -= CODE_BITS;
            }
        }
        out
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("toolcrab-tts-voices-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn counts_per_language_and_none_for_the_unvoiced() {
        for (language, _, count) in LANGUAGES {
            assert_eq!(voices(language).len(), count, "{language:?}");
            assert!(voices(language).iter().all(|v| v.language == language));
        }
        assert_eq!(all().count(), 102);
        for language in [Language::Tr, Language::Ja, Language::Other] {
            assert!(voices(language).is_empty());
            assert_eq!(recommended_voice(language), None);
        }
    }

    #[test]
    fn ids_are_unique_stable_and_found() {
        let mut seen = HashSet::new();
        for (language, code, _) in LANGUAGES {
            for v in voices(language) {
                assert!(seen.insert(v.id), "duplicate {}", v.id);
                let suffix = match (v.kind, v.number) {
                    (VoiceKind::Female, Some(n)) => format!("f{n}"),
                    (VoiceKind::Male, Some(n)) => format!("m{n}"),
                    (VoiceKind::Child, None) => "child".into(),
                    (VoiceKind::Teenager, None) => "teen".into(),
                    (VoiceKind::ElderlyMale, None) => "mold".into(),
                    (VoiceKind::ElderlyFemale, None) => "fold".into(),
                    (VoiceKind::VeryLowMale, None) => "mlow".into(),
                    (VoiceKind::VeryHighFemale, None) => "fhigh".into(),
                    other => panic!("{}: {other:?}", v.id),
                };
                assert_eq!(v.id, format!("{code}-{suffix}"));
                assert_eq!(voice(v.id), Some(v));
            }
        }
        for missing in [
            "", "ru", "ru-f5", "ru-m0", "en-fhigh", "ru-mlow", "RU-F1", "tr-f1",
        ] {
            assert_eq!(voice(missing), None, "{missing}");
        }
    }

    #[test]
    fn display_order_and_who_has_the_extras() {
        use VoiceKind::*;
        let main = [
            (Female, Some(1)),
            (Female, Some(2)),
            (Female, Some(3)),
            (Female, Some(4)),
            (Male, Some(1)),
            (Male, Some(2)),
            (Male, Some(3)),
            (Male, Some(4)),
        ];
        let four = [Child, Teenager, ElderlyMale, ElderlyFemale];
        for (language, _, _) in LANGUAGES {
            let extra: &[VoiceKind] = match language {
                Language::Uk => &[
                    Child,
                    Teenager,
                    ElderlyMale,
                    ElderlyFemale,
                    VeryLowMale,
                    VeryHighFemale,
                ],
                Language::Ru | Language::De | Language::Es | Language::Fr => {
                    &[Child, Teenager, ElderlyMale, ElderlyFemale, VeryHighFemale]
                }
                _ => &four,
            };
            let want: Vec<_> = main
                .into_iter()
                .chain(extra.iter().map(|&kind| (kind, None)))
                .collect();
            let got: Vec<_> = voices(language)
                .iter()
                .map(|v| (v.kind, v.number))
                .collect();
            assert_eq!(got, want, "{language:?}");
        }
    }

    #[test]
    fn the_recommended_voice_is_the_first_female_voice() {
        for (language, code, _) in LANGUAGES {
            let v = recommended_voice(language).unwrap();
            assert_eq!(v.id, format!("{code}-f1"));
            assert_eq!((v.kind, v.number), (VoiceKind::Female, Some(1)));
        }
    }

    #[test]
    fn every_rvq_is_whole_frames_of_codebook_entries_and_7_to_13_seconds() {
        let frame_bytes = CODEBOOKS * CODE_BITS / 8;
        let mut distinct = HashSet::new();
        for v in all() {
            assert_eq!(v.rvq.len() % frame_bytes, 0, "{}", v.id);
            let frames = v.rvq.len() / frame_bytes;
            let secs = frames as f64 / f64::from(FRAME_RATE);
            assert!((7.0..=13.0).contains(&secs), "{}: {secs} s", v.id);
            let codes = codes(v.rvq);
            assert_eq!(codes.len(), frames * CODEBOOKS, "{}", v.id);
            assert!(codes.iter().all(|&c| c < CODEBOOK_SIZE), "{}", v.id);
            assert!(
                distinct.insert(v.rvq),
                "{}: the same bytes as another",
                v.id
            );
        }
    }

    #[test]
    fn the_code_reader_matches_the_packing() {
        assert_eq!(codes(&[0xFF; 11]), [2047; 8]);
        assert_eq!(codes(&[0; 11]), [0; 8]);
        assert_eq!(codes(&[0xFF, 0x03]), [1023]);
        assert_eq!(codes(&[0x00, 0x04]), [1024]);
    }

    #[test]
    fn every_text_is_one_trimmed_line() {
        for v in all() {
            assert!(!v.text.is_empty(), "{}", v.id);
            assert_eq!(v.text, v.text.trim(), "{}", v.id);
            assert!(!v.text.contains(['\n', '\r']), "{}", v.id);
            assert!(v.text.chars().count() <= engine::MAX_TEXT_CHARS, "{}", v.id);
        }
    }

    #[test]
    fn written_once_and_rewritten_when_wrong() {
        let dir = temp_dir("write");
        let v = voice("uk-mlow").unwrap();
        let path = dir.join("uk-mlow.rvq");

        let written = v.write_to(&dir).unwrap();
        assert_eq!(written.path, path);
        assert_eq!(written.text, v.text);
        assert_eq!(fs::read(&path).unwrap(), v.rvq);

        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(v.write_to(&dir).unwrap(), written);
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            old,
            "rewritten"
        );

        for wrong in [&v.rvq[..v.rvq.len() - 1], &[][..], &[0; 11][..]] {
            fs::write(&path, wrong).unwrap();
            assert_eq!(v.write_to(&dir).unwrap(), written);
            assert_eq!(fs::read(&path).unwrap(), v.rvq);
        }
        let mut longer = v.rvq.to_vec();
        longer.push(0);
        fs::write(&path, longer).unwrap();
        v.write_to(&dir).unwrap();
        assert_eq!(fs::read(&path).unwrap(), v.rvq);

        let other = voice("uk-f1").unwrap().write_to(&dir).unwrap();
        assert_eq!(fs::read(other.path).unwrap(), voice("uk-f1").unwrap().rvq);
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["uk-f1.rvq", "uk-mlow.rvq"], "no partial file left");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unwritable_place_is_an_error() {
        let dir = temp_dir("unwritable");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a-file");
        fs::write(&file, b"x").unwrap();
        let v = recommended_voice(Language::En).unwrap();
        assert!(v.write_to(&file.join("voices")).is_err(), "under a file");

        let taken = dir.join("taken");
        fs::create_dir_all(taken.join(format!("{}.rvq", v.id))).unwrap();
        assert!(v.write_to(&taken).is_err(), "the target is a folder");
        assert_eq!(
            names(&taken),
            [format!("{}.rvq", v.id)],
            "no partial file left"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = dir.join("locked");
            fs::create_dir(&locked).unwrap();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
            assert!(v.write_to(&locked).is_err(), "read-only folder");
            assert!(names(&locked).is_empty(), "no partial file left");
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `path`'s bytes, tried for up to about a second while the read fails: on Windows a file
    /// is briefly unreadable while another writer's rename replaces it.
    fn read_soon(path: &Path) -> io::Result<Vec<u8>> {
        let mut tries = 0;
        loop {
            match fs::read(path) {
                Err(_) if tries < 100 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(10));
                }
                read => return read,
            }
        }
    }

    #[test]
    fn many_writers_at_once_all_succeed_and_leave_the_right_files() {
        const THREADS: usize = 8;
        const ROUNDS: usize = 100;
        let dir = temp_dir("concurrent");
        let pair = [voice("uk-mlow").unwrap(), voice("uk-f1").unwrap()];
        let barrier = std::sync::Barrier::new(THREADS);
        // Failures are collected, not panicked on, so that no thread leaves the others waiting
        // at the barrier.
        let failures: Vec<String> = std::thread::scope(|s| {
            let threads: Vec<_> = (0..THREADS)
                .map(|t| {
                    let (dir, barrier) = (&dir, &barrier);
                    s.spawn(move || {
                        let mut failures = Vec::new();
                        for round in 0..ROUNDS {
                            // Half the threads write one voice and half the other, into a fresh
                            // folder each round, so every round races on a missing file.
                            let v = pair[t % 2];
                            barrier.wait();
                            match v
                                .write_to(&dir.join(round.to_string()))
                                .and_then(|w| read_soon(&w.path))
                            {
                                Err(e) => failures.push(format!("{} round {round}: {e}", v.id)),
                                Ok(bytes) if bytes != v.rvq => {
                                    failures.push(format!("{} round {round}: wrong bytes", v.id))
                                }
                                Ok(_) => {}
                            }
                        }
                        failures
                    })
                })
                .collect();
            threads
                .into_iter()
                .flat_map(|t| t.join().unwrap())
                .collect()
        });
        assert_eq!(failures, Vec::<String>::new());
        for round in 0..ROUNDS {
            let round_dir = dir.join(round.to_string());
            assert_eq!(
                names(&round_dir),
                ["uk-f1.rvq", "uk-mlow.rvq"],
                "round {round}"
            );
            for v in pair {
                assert_eq!(
                    fs::read(round_dir.join(format!("{}.rvq", v.id))).unwrap(),
                    v.rvq
                );
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
