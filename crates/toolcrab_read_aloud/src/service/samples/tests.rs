//! The decoder on small fixtures (made with the recorder's ffmpeg line), the shipped samples against their manifest, and the recorder itself
//! (ignored: it needs the real helper and model, `scripts/record-voice-samples.sh` runs it).

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use sha2::{Digest, Sha256};
use toolcrab_speech::wav;
use toolcrab_tts::engine::DEFAULT_SEED;
use toolcrab_tts::models::ModelSet;
use toolcrab_tts::tier::{GPU_STEPS, T_SHIFT};
use toolcrab_tts::voices::{self, Voice};
use toolcrab_tts::{Engine, Language, LoadOptions, Piece, ProcessEngine, Quant, Unit};

use super::*;
use crate::service::read::sample_pieces;
use crate::service::tests::folder;

/// 0.5 s of 440 Hz at half scale in both channels.
const TONE: &[u8] = include_bytes!("../fixtures/tone.ogg");
/// 0.5 s of 440 Hz left and 880 Hz right, at half scale.
const LEFT_RIGHT: &[u8] = include_bytes!("../fixtures/left-right.ogg");
/// `TONE` at 48 kHz.
const TONE_48K: &[u8] = include_bytes!("../fixtures/tone-48k.ogg");

const RECORD: &str = "scripts/record-voice-samples.sh";
/// The manifest of the shipped samples, written by the recorder.
const MANIFEST: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../toolcrab_tts/voices/samples.sha256"
);
/// What the samples are recorded with: the GPU tier's set and steps.
const SET: Quant = Quant::Q8;
const STEPS: u32 = GPU_STEPS;

fn rate() -> f64 {
    f64::from(SAMPLE_RATE)
}

/// The pitch of `pcm` in Hz, from its zero crossings.
fn pitch(pcm: &[i16]) -> f64 {
    let crossings = pcm.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count();
    crossings as f64 / 2.0 / (pcm.len() as f64 / rate())
}

fn peak(pcm: &[i16]) -> u16 {
    pcm.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0)
}

fn near(value: f64, expected: f64, share: f64) -> bool {
    (value - expected).abs() <= expected * share
}

#[test]
fn a_tone_decodes_to_one_unit_of_its_length_pitch_and_level() {
    let units = decode(TONE).unwrap();
    assert_eq!(units.len(), 1);
    let unit = &units[0];
    assert!((12_000..=12_064).contains(&unit.len()), "{}", unit.len());
    assert!(near(pitch(unit), 440.0, 0.03), "{}", pitch(unit));
    assert!(near(f64::from(peak(unit)), 16_384.0, 0.1), "{}", peak(unit));
}

#[test]
fn the_first_channel_is_taken() {
    let unit = &decode(LEFT_RIGHT).unwrap()[0];
    assert!(near(pitch(unit), 440.0, 0.03), "{}", pitch(unit));
}

#[test]
fn chained_streams_are_units_in_their_order() {
    let units = decode(&[TONE, LEFT_RIGHT, TONE].concat()).unwrap();
    assert_eq!(units.len(), 3);
    let tone = decode(TONE).unwrap().remove(0);
    assert_eq!(units[0], tone, "the first as alone");
    assert_eq!(
        units[1],
        decode(LEFT_RIGHT).unwrap()[0],
        "the second as alone"
    );
    assert_eq!(units[2], tone, "the same stream again, as alone");
}

#[test]
fn a_stream_at_another_rate_is_refused_first_or_chained() {
    for bytes in [TONE_48K.to_vec(), [TONE, TONE_48K].concat()] {
        let error = decode(&bytes).unwrap_err();
        assert!(error.contains("48000 Hz"), "{error}");
    }
}

#[test]
fn broken_bytes_are_an_error_never_a_panic() {
    let garbage: Vec<u8> = (0..4_096u32).map(|n| (n * 37 % 251) as u8).collect();
    let mut wrong_magic = TONE.to_vec();
    wrong_magic[0..4].copy_from_slice(b"JUNK");
    let mut flipped = TONE.to_vec();
    let middle = flipped.len() / 2;
    flipped[middle] ^= 0xff;
    let mut broken: Vec<(String, Vec<u8>)> = vec![
        ("empty".into(), Vec::new()),
        ("garbage".into(), garbage),
        ("wrong magic".into(), wrong_magic),
        ("a flipped byte".into(), flipped),
        (
            "a broken second stream".into(),
            [TONE, &TONE[..TONE.len() / 2]].concat(),
        ),
        ("garbage after a stream".into(), [TONE, b"garbage"].concat()),
    ];
    for cut in [1, 4, 27, 28, 100, TONE.len() / 2, TONE.len() - 1] {
        broken.push((format!("cut at {cut}"), TONE[..cut].to_vec()));
    }
    for (what, bytes) in broken {
        assert!(decode(&bytes).is_err(), "{what}");
    }
}

/// The tone generated here, encoded with the recorder's ffmpeg line when ffmpeg is installed;
/// without it, the fixtures stand for that line.
#[test]
fn a_tone_round_trips_through_the_recorders_encoder() {
    let ffmpeg = ["ffmpeg", "/opt/homebrew/bin/ffmpeg", "/usr/bin/ffmpeg"]
        .into_iter()
        .find(|path| Command::new(path).arg("-version").output().is_ok());
    let Some(ffmpeg) = ffmpeg else {
        eprintln!("skipped: no ffmpeg");
        return;
    };
    let dir = folder("samples-round-trip");
    let tone: Vec<i16> = (0..18_000)
        .map(|n| (12_000.0 * (std::f64::consts::TAU * 330.0 * f64::from(n) / rate()).sin()) as i16)
        .collect();
    std::fs::write(
        dir.join("in.wav"),
        wav::encode_pcm(SAMPLE_RATE, &tone).unwrap(),
    )
    .unwrap();
    let encoded = Command::new(ffmpeg)
        .current_dir(&dir)
        .args(["-loglevel", "error", "-i", "in.wav", "-c:a", "vorbis"])
        .args(["-strict", "experimental", "-af", "pan=stereo|c0=c0|c1=c0"])
        .args(["-q:a", "5", "out.ogg"])
        .status()
        .unwrap();
    assert!(encoded.success());
    let units = decode(&std::fs::read(dir.join("out.ogg")).unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(units.len(), 1);
    let unit = &units[0];
    assert!(
        near(unit.len() as f64, tone.len() as f64, 0.02),
        "{}",
        unit.len()
    );
    assert!(near(pitch(unit), 330.0, 0.03), "{}", pitch(unit));
    assert!(near(f64::from(peak(unit)), 12_000.0, 0.1), "{}", peak(unit));
}

#[test]
fn forget_old_removes_only_the_old_cache_and_a_missing_one_is_nothing() {
    let dir = folder("samples-forget");
    forget_old(&dir);
    std::fs::create_dir_all(dir.join(OLD_CACHE)).unwrap();
    std::fs::write(dir.join(OLD_CACHE).join("a.wav"), b"x").unwrap();
    std::fs::write(dir.join("model.gguf"), b"m").unwrap();
    forget_old(&dir);
    assert!(!dir.join(OLD_CACHE).exists());
    assert!(dir.join("model.gguf").exists(), "the model stays");
    forget_old(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every shipped voice with its language's code and language.
fn shipped() -> impl Iterator<Item = (&'static str, Language, &'static Voice)> {
    crate::LANGUAGES.iter().flat_map(|&(code, language)| {
        voices::voices(language)
            .iter()
            .map(move |voice| (code, language, voice))
    })
}

/// Everything a sample's sound is recorded from, but the app's version.
struct Recording<'a> {
    set: &'static ModelSet,
    voice: &'static Voice,
    text: &'a str,
    pieces: Vec<Piece>,
    steps: u32,
    seed: u64,
    t_shift: f32,
}

impl Recording<'static> {
    /// The sample of `code` in `voice` as the recorder records it.
    fn of(code: &'static str, language: Language, voice: &'static Voice) -> Self {
        let text = crate::sample(code);
        Recording {
            set: ModelSet::of(SET),
            voice,
            text,
            pieces: sample_pieces(text, language),
            steps: STEPS,
            seed: DEFAULT_SEED,
            t_shift: T_SHIFT,
        }
    }
}

impl Recording<'_> {
    /// The sha256 of every field in lowercase hex.
    fn hash(&self) -> String {
        let mut hash = Sha256::new();
        let mut field = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        field(b"toolcrab-voice-sample-1");
        field(self.set.model.sha256.as_bytes());
        field(self.set.codec.sha256.as_bytes());
        field(self.voice.id.as_bytes());
        field(self.voice.rvq);
        field(self.voice.text.as_bytes());
        field(self.text.as_bytes());
        for piece in &self.pieces {
            field(piece.text.as_bytes());
            match piece.duration {
                Some(seconds) => field(&seconds.to_bits().to_le_bytes()),
                None => field(&[]),
            }
        }
        field(&self.steps.to_le_bytes());
        field(&self.seed.to_le_bytes());
        field(&self.t_shift.to_bits().to_le_bytes());
        field(&SAMPLE_RATE.to_le_bytes());
        hash.finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

/// The manifest the shipped samples must match: one line per voice, its hash then its id.
fn manifest() -> String {
    let mut text = format!(
        "# What each voice's sample is recorded from (sha256), then the voice. Written by {RECORD}.\n"
    );
    for (code, language, voice) in shipped() {
        let hash = Recording::of(code, language, voice).hash();
        writeln!(text, "{hash} {}", voice.id).unwrap();
    }
    text
}

#[test]
fn the_hash_changes_with_each_part_of_a_recording() {
    let voice = voices::voice("de-f1").unwrap();
    let base = || Recording::of("de", Language::De, voice);
    let other = voices::voice("de-f2").unwrap();
    let mut changed = vec![
        Recording {
            set: ModelSet::of(Quant::Q4),
            ..base()
        },
        Recording {
            voice: other,
            ..base()
        },
        Recording {
            text: "Hallo!",
            ..base()
        },
        Recording {
            steps: STEPS + 1,
            ..base()
        },
        Recording {
            seed: DEFAULT_SEED + 1,
            ..base()
        },
        Recording {
            t_shift: T_SHIFT + f32::EPSILON,
            ..base()
        },
    ];
    let mut cut = base();
    cut.pieces.pop();
    changed.push(cut);
    let mut longer = base();
    longer.pieces[0].duration = Some(1.0);
    changed.push(longer);
    let mut reworded = base();
    reworded.pieces[0].text.push(' ');
    changed.push(reworded);
    let mut hashes: Vec<String> = changed.iter().map(Recording::hash).collect();
    hashes.push(base().hash());
    let count = hashes.len();
    hashes.sort();
    hashes.dedup();
    assert_eq!(hashes.len(), count, "each change its own hash");
    assert_eq!(
        base().hash(),
        base().hash(),
        "the same recording, the same hash"
    );
}

#[test]
fn every_shipped_voice_has_a_sample_that_plays() {
    for &(_, language) in &crate::LANGUAGES {
        assert!(!voices::voices(language).is_empty(), "{language:?}");
    }
    for (code, language, voice) in shipped() {
        let id = voice.id;
        let units = decode(voice.sample)
            .unwrap_or_else(|error| panic!("{id}: {error}; re-record with {RECORD}"));
        let pieces = sample_pieces(crate::sample(code), language).len();
        assert_eq!(units.len(), pieces, "{id}: one recording per unit");
        let seconds = units.iter().map(Vec::len).sum::<usize>() as f64 / rate();
        assert!((1.0..=12.0).contains(&seconds), "{id}: {seconds} s");
        for unit in &units {
            assert!(peak(unit) > 1_000, "{id}: a silent unit");
        }
    }
}

#[test]
fn the_shipped_samples_match_what_they_are_recorded_from() {
    let shipped = std::fs::read_to_string(MANIFEST).unwrap_or_default();
    let expected = manifest();
    let stale: Vec<&str> = expected
        .lines()
        .filter(|line| !line.starts_with('#') && !shipped.lines().any(|kept| kept == *line))
        .filter_map(|line| line.split(' ').nth(1))
        .collect();
    assert!(
        stale.is_empty(),
        "the samples of {} are stale: re-record them with {RECORD}",
        stale.join(", ")
    );
    assert_eq!(shipped, expected, "re-record the samples with {RECORD}");
}

/// Records every voice's sample with the real model, as a reading voices it, without sound:
/// `$TOOLCRAB_SAMPLES_OUT/<code>/<id>/<unit>.wav` and the manifest there.
#[test]
#[ignore = "needs the real helper and model; run scripts/record-voice-samples.sh"]
fn record_voice_samples() {
    let env = |name: &str| {
        std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set; run {RECORD}"))
    };
    let helper = PathBuf::from(env("TOOLCRAB_TTS_HELPER"));
    let models = PathBuf::from(env("TOOLCRAB_VOICE_MODELS"));
    let out = PathBuf::from(env("TOOLCRAB_SAMPLES_OUT"));
    let set = ModelSet::of(SET);
    let engine = ProcessEngine::new(helper);
    let loaded = engine
        .load(
            &models.join(set.model.name),
            &models.join(set.codec.name),
            &LoadOptions::default(),
        )
        .unwrap();
    for (code, language, voice) in shipped() {
        let recording = Recording::of(code, language, voice);
        let engine_voice = voice.write_to(&out.join("voices")).unwrap();
        let dir = out.join(code).join(voice.id);
        std::fs::create_dir_all(&dir).unwrap();
        for (n, piece) in recording.pieces.iter().enumerate() {
            let unit = Unit {
                text: piece.text.clone(),
                voice: engine_voice.clone(),
                duration: piece.duration,
                steps: recording.steps,
                seed: recording.seed,
            };
            let mut pcm = Vec::new();
            engine
                .speak(
                    &loaded,
                    &unit,
                    &mut |s| pcm.extend_from_slice(s),
                    &AtomicBool::new(false),
                )
                .unwrap();
            let bytes = wav::encode_pcm(SAMPLE_RATE, &pcm).unwrap();
            std::fs::write(dir.join(format!("{n}.wav")), bytes).unwrap();
        }
        eprintln!("recorded {}", voice.id);
    }
    std::fs::write(out.join("samples.sha256"), manifest()).unwrap();
}
