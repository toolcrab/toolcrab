//! The dictations on disk under `<root>` (the feature's data folder): one folder per dictation,
//! `sessions/<id>/dictation.json` (rewritten atomically after each change) beside its `audio.wav`,
//! `state.json` with what outlives a dictation, `tags.json` with the tags and `replacements.json`
//! with the replacements, `voice_phrases.json` with the user's phrases of the built-in voice
//! commands, `voice_commands.json` with the user's own voice commands, `actions.json` with the text
//! actions ([`SavedActions`]). There is no index: the list is a scan of the folders.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use toolcrab_core::calendar::{civil_from_days, days_from_civil};
use toolcrab_core::{VersionedFile, has_broken_copy};
use toolcrab_speech::wav;

use super::actions::SavedActions;
use super::dictation::Dictation;
use super::replacements::Replacement;
use super::tags::Tag;
use super::voice::{OwnCommand, UserPhrase};

const DICTATION: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a dictation file",
    unknown_version: "unknown dictation version",
    invalid: "invalid dictation",
};

const STATE: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a dictation state file",
    unknown_version: "unknown dictation state version",
    invalid: "invalid dictation state",
};

const TAGS: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a dictation tags file",
    unknown_version: "unknown dictation tags version",
    invalid: "invalid dictation tags",
};

const REPLACEMENTS: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a dictation replacements file",
    unknown_version: "unknown dictation replacements version",
    invalid: "invalid dictation replacements",
};

const VOICE_PHRASES: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a voice phrases file",
    unknown_version: "unknown voice phrases version",
    invalid: "invalid voice phrases",
};

const VOICE_COMMANDS: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a voice commands file",
    unknown_version: "unknown voice commands version",
    invalid: "invalid voice commands",
};

const ACTIONS: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a text actions file",
    unknown_version: "unknown text actions version",
    invalid: "invalid text actions",
};

const SESSIONS: &str = "sessions";
const JSON: &str = "dictation.json";
const AUDIO: &str = "audio.wav";

#[derive(Serialize, Deserialize)]
struct DictationFile {
    version: u32,
    #[serde(flatten)]
    dictation: Dictation,
}

/// What outlives a single dictation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remembered {
    /// The last language detected with confidence, for the next dictation's start.
    pub last_language: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct TagsFile {
    version: u32,
    tags: Vec<Tag>,
}

#[derive(Serialize, Deserialize)]
struct ReplacementsFile {
    version: u32,
    #[serde(flatten)]
    saved: SavedReplacements,
}

/// What `replacements.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedReplacements {
    /// The user's, in order.
    pub replacements: Vec<Replacement>,
    /// The `heard` of each built-in pair switched off, lowercase; missing in files written
    /// before the built-in pairs.
    #[serde(default)]
    pub builtin_off: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct VoicePhrasesFile {
    version: u32,
    phrases: Vec<UserPhrase>,
}

#[derive(Serialize, Deserialize)]
struct VoiceCommandsFile {
    version: u32,
    commands: Vec<OwnCommand>,
}

#[derive(Serialize, Deserialize)]
struct ActionsFile {
    version: u32,
    #[serde(flatten)]
    saved: SavedActions,
}

#[derive(Serialize, Deserialize)]
struct StateFile {
    version: u32,
    #[serde(flatten)]
    remembered: Remembered,
}

/// The audio file of a session folder, as the scan found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wav {
    Missing,
    /// Samples at [`toolcrab_speech::SAMPLE_RATE`].
    Samples(u32),
    /// There, but not a wav this app writes.
    Broken(String),
}

/// One session folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The folder's name, a valid id.
    pub id: String,
    /// `None` when `dictation.json` is missing or was broken.
    pub dictation: Option<Dictation>,
    /// Why `dictation.json` could not be read (it was moved aside).
    pub error: Option<String>,
    /// A `dictation.json.broken*` copy is in the folder (moved aside now or at an earlier start).
    pub broken_copy: bool,
    pub wav: Wav,
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn state_path(&self) -> PathBuf {
        self.root.join("state.json")
    }

    /// The session folder of `id`; refused for a text that is not an id, so no path leaves
    /// `sessions/`.
    pub fn session_dir(&self, id: &str) -> Result<PathBuf> {
        if parse_id(id).is_none() {
            bail!("not a dictation id: {id:?}");
        }
        Ok(self.root.join(SESSIONS).join(id))
    }

    /// Where the recording of `id` is written.
    pub fn audio_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self.session_dir(id)?.join(AUDIO))
    }

    /// Where a probe's recording is written, outside `sessions/`: it is never a dictation.
    pub fn probe_path(&self) -> PathBuf {
        self.root.join("probe.wav")
    }

    /// Writes `dictation` into its folder, making the folder when needed.
    pub fn save(&self, dictation: &Dictation) -> Result<()> {
        let file = DictationFile {
            version: DICTATION.version,
            dictation: dictation.clone(),
        };
        DICTATION.save(&self.session_dir(&dictation.id)?.join(JSON), &file)
    }

    /// The saved dictation `id`; `None` without a file. A broken file is moved aside to
    /// `dictation.json.broken` (`.broken.1`, … when taken) and the error says so.
    pub fn load(&self, id: &str) -> Result<Option<Dictation>> {
        let path = self.session_dir(id)?.join(JSON);
        DICTATION.load(&path, |file: DictationFile| Ok(file.dictation))
    }

    /// Every session folder, oldest first. Entries whose name is not an id, and links, are
    /// skipped; no `sessions/` folder gives none.
    pub fn scan(&self) -> Result<Vec<Found>> {
        let dir = self.root.join(SESSIONS);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", dir.display()));
            }
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry.with_context(|| format!("cannot read {}", dir.display()))?;
            let Ok(id) = entry.file_name().into_string() else {
                continue;
            };
            if parse_id(&id).is_none() || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let (dictation, error) = match self.load(&id) {
                Ok(dictation) => (dictation, None),
                Err(error) => (None, Some(format!("{error:#}"))),
            };
            found.push(Found {
                wav: read_wav(&entry.path().join(AUDIO)),
                broken_copy: has_broken_copy(&entry.path().join(JSON)),
                id,
                dictation,
                error,
            });
        }
        found.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(found)
    }

    /// `dictation` as [`Store::scan`] would find it, with its audio as it is on the disk now.
    pub fn left_of(&self, dictation: &Dictation) -> Found {
        let wav = match self.audio_path(&dictation.id) {
            Ok(path) => read_wav(&path),
            Err(error) => Wav::Broken(format!("{error:#}")),
        };
        Found {
            id: dictation.id.clone(),
            dictation: Some(dictation.clone()),
            error: None,
            broken_copy: false,
            wav,
        }
    }

    /// Removes the folder of `id` with everything in it; a missing folder is fine, and so is one
    /// that stays but is empty.
    pub fn delete(&self, id: &str) -> Result<()> {
        let dir = self.session_dir(id)?;
        match fs::remove_dir_all(&dir) {
            Err(error) if is_empty(&dir) => {
                log::warn!("the empty folder {} stays: {error}", dir.display());
                Ok(())
            }
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(error).with_context(|| format!("cannot remove {}", dir.display()))
            }
            _ => Ok(()),
        }
    }

    /// The saved `state.json`; the defaults without one. A broken one is moved aside like a
    /// broken `dictation.json`.
    pub fn load_state(&self) -> Result<Remembered> {
        let state = STATE.load(&self.state_path(), |file: StateFile| Ok(file.remembered))?;
        Ok(state.unwrap_or_default())
    }

    pub fn save_state(&self, remembered: &Remembered) -> Result<()> {
        let file = StateFile {
            version: STATE.version,
            remembered: remembered.clone(),
        };
        STATE.save(&self.state_path(), &file)
    }

    fn tags_path(&self) -> PathBuf {
        self.root.join("tags.json")
    }

    /// The saved `tags.json`; none without one. A broken one is moved aside like a broken
    /// `dictation.json`.
    pub fn load_tags(&self) -> Result<Vec<Tag>> {
        let tags = TAGS.load(&self.tags_path(), |file: TagsFile| Ok(file.tags))?;
        Ok(tags.unwrap_or_default())
    }

    pub fn save_tags(&self, tags: &[Tag]) -> Result<()> {
        let file = TagsFile {
            version: TAGS.version,
            tags: tags.to_vec(),
        };
        TAGS.save(&self.tags_path(), &file)
    }

    fn replacements_path(&self) -> PathBuf {
        self.root.join("replacements.json")
    }

    /// The saved `replacements.json`; empty without one. A broken one is moved aside like a broken
    /// `dictation.json`.
    pub fn load_replacements(&self) -> Result<SavedReplacements> {
        let path = self.replacements_path();
        let saved = REPLACEMENTS.load(&path, |file: ReplacementsFile| Ok(file.saved))?;
        Ok(saved.unwrap_or_default())
    }

    pub fn save_replacements(&self, saved: &SavedReplacements) -> Result<()> {
        let file = ReplacementsFile {
            version: REPLACEMENTS.version,
            saved: saved.clone(),
        };
        REPLACEMENTS.save(&self.replacements_path(), &file)
    }

    fn voice_phrases_path(&self) -> PathBuf {
        self.root.join("voice_phrases.json")
    }

    /// The saved `voice_phrases.json`; none without one. A broken one is moved aside like a broken
    /// `dictation.json`.
    pub fn load_voice_phrases(&self) -> Result<Vec<UserPhrase>> {
        let path = self.voice_phrases_path();
        let phrases = VOICE_PHRASES.load(&path, |file: VoicePhrasesFile| Ok(file.phrases))?;
        Ok(phrases.unwrap_or_default())
    }

    pub fn save_voice_phrases(&self, phrases: &[UserPhrase]) -> Result<()> {
        let file = VoicePhrasesFile {
            version: VOICE_PHRASES.version,
            phrases: phrases.to_vec(),
        };
        VOICE_PHRASES.save(&self.voice_phrases_path(), &file)
    }

    fn voice_commands_path(&self) -> PathBuf {
        self.root.join("voice_commands.json")
    }

    /// The saved `voice_commands.json`; none without one. A broken one is moved aside like a broken
    /// `dictation.json`.
    pub fn load_voice_commands(&self) -> Result<Vec<OwnCommand>> {
        let path = self.voice_commands_path();
        let commands = VOICE_COMMANDS.load(&path, |file: VoiceCommandsFile| Ok(file.commands))?;
        Ok(commands.unwrap_or_default())
    }

    pub fn save_voice_commands(&self, commands: &[OwnCommand]) -> Result<()> {
        let file = VoiceCommandsFile {
            version: VOICE_COMMANDS.version,
            commands: commands.to_vec(),
        };
        VOICE_COMMANDS.save(&self.voice_commands_path(), &file)
    }

    fn actions_path(&self) -> PathBuf {
        self.root.join("actions.json")
    }

    /// The saved `actions.json`; none of the user's without one. A broken one is moved aside like a
    /// broken `dictation.json`.
    pub fn load_actions(&self) -> Result<SavedActions> {
        let saved = ACTIONS.load(&self.actions_path(), |file: ActionsFile| Ok(file.saved))?;
        Ok(saved.unwrap_or_default())
    }

    pub fn save_actions(&self, saved: &SavedActions) -> Result<()> {
        let file = ActionsFile {
            version: ACTIONS.version,
            saved: saved.clone(),
        };
        ACTIONS.save(&self.actions_path(), &file)
    }
}

fn is_empty(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none())
}

fn read_wav(path: &Path) -> Wav {
    match wav::sample_count(path) {
        Ok(samples) => Wav::Samples(samples),
        Err(error) if error.kind() == ErrorKind::NotFound => Wav::Missing,
        Err(error) => Wav::Broken(error.to_string()),
    }
}

const DAY_SECONDS: i64 = 86_400;

/// The id of a dictation started at `started_at` (unix ms): its UTC second as
/// `YYYYMMDDTHHMMSS` and `random` as 4 hex digits, such as `20261125T142233-7f3a`.
pub fn new_id(started_at: u64, random: u16) -> String {
    let seconds = (started_at / 1000) as i64;
    let (year, month, day) = civil_from_days(seconds.div_euclid(DAY_SECONDS));
    let time = seconds.rem_euclid(DAY_SECONDS);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}-{random:04x}",
        time / 3600,
        time / 60 % 60,
        time % 60
    )
}

/// The start of `id`'s second in unix ms; `None` when `id` is not exactly what [`new_id`] makes.
pub fn parse_id(id: &str) -> Option<u64> {
    let bytes = id.as_bytes();
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = bytes.get(range)?;
        part.iter()
            .all(u8::is_ascii_digit)
            .then(|| part.iter().fold(0, |n, b| n * 10 + i64::from(b - b'0')))
    };
    if bytes.len() != 20 || bytes[8] != b'T' || bytes[15] != b'-' {
        return None;
    }
    let random = u16::from_str_radix(id.get(16..)?, 16).ok()?;
    let days = days_from_civil(digits(0..4)?, digits(4..6)?, digits(6..8)?);
    let seconds =
        days * DAY_SECONDS + digits(9..11)? * 3600 + digits(11..13)? * 60 + digits(13..15)?;
    let millis = u64::try_from(seconds).ok()?.checked_mul(1000)?;
    // Out-of-range fields (month 13, 25 h) and upper-case hex do not survive the round trip.
    (new_id(millis, random) == id).then_some(millis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::{self, Gap, Quiet, Waiting};
    use crate::testing::chunk;
    use crate::worker::Failure;
    use toolcrab_core::testing::{TempDir, assert_mode};
    use toolcrab_platform::AppId;
    use toolcrab_speech::wav::WavSink;

    /// 2026-11-25 14:22:33.250 UTC.
    const STARTED: u64 = 1_795_616_553_250;
    const ID: &str = "20261125T142233-7f3a";

    pub(crate) fn write_wav(path: &Path, samples: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut sink = WavSink::create(path).unwrap();
        sink.write(&vec![0.25; samples]).unwrap();
        sink.finish().unwrap();
    }

    #[test]
    fn ids_are_the_utc_second_and_four_hex_digits() {
        assert_eq!(new_id(STARTED, 0x7f3a), ID);
        assert_eq!(new_id(0, 0), "19700101T000000-0000");
        assert_eq!(
            new_id(999, 0xffff),
            "19700101T000000-ffff",
            "milliseconds are cut"
        );
        assert_eq!(
            new_id(951_782_400_000, 1),
            "20000229T000000-0001",
            "a leap day"
        );
        assert_eq!(new_id(4_102_444_799_000, 0xa), "20991231T235959-000a");
        assert_eq!(parse_id(ID), Some(STARTED - 250));
        assert_eq!(parse_id("19700101T000000-0000"), Some(0));
        assert_eq!(parse_id("20000229T000000-0001"), Some(951_782_400_000));
    }

    #[test]
    fn only_exact_ids_parse() {
        for wrong in [
            "",
            "20261125T142233-7f3",
            "20261125T142233-7f3a0",
            "20261125T142233-7F3A",
            "20261125T142233_7f3a",
            "20261125t142233-7f3a",
            "20261325T142233-7f3a",
            "20261131T142233-7f3a",
            "20260229T142233-7f3a",
            "20261125T242233-7f3a",
            "20261125T146033-7f3a",
            "20261125T142260-7f3a",
            "2026112xT142233-7f3a",
            "20261125T142233-+f3a",
            "../../../../etc-7f3a",
            "20261125T142233-7f3ä",
        ] {
            assert_eq!(parse_id(wrong), None, "{wrong:?}");
        }
    }

    fn fixture() -> Dictation {
        let mut d = dictation::start(
            &[],
            ID.into(),
            STARTED,
            Some(AppId::bundle("com.apple.TextEdit")),
        )
        .unwrap();
        d.append(chunk(0, 16_000, "Привіт.")).unwrap();
        d.gap(Gap {
            at: 16_000,
            ms: 120,
        })
        .unwrap();
        d.stop(2_500, Some(Waiting::NoModel)).unwrap();
        d
    }

    const FIXTURE: &str = r#"{
  "version": 1,
  "id": "20261125T142233-7f3a",
  "started_at": 1795616553250,
  "duration_ms": 2500,
  "state": "pending",
  "waiting": "no_model",
  "recovered": false,
  "consumed": 16000,
  "chunks": [
    {
      "start": 0,
      "end": 16000,
      "lang": "en",
      "p": 0.5,
      "source": "detected",
      "text": "Привіт.",
      "dropped_stock": false,
      "decode_ms": 10
    }
  ],
  "text": "Привіт.",
  "model": null,
  "app": "com.apple.TextEdit",
  "labels": [],
  "audio": "kept",
  "gaps": [
    {
      "at": 16000,
      "ms": 120
    }
  ],
  "error": null
}"#;

    /// `file` holding `text` in a fresh store folder.
    fn store_with(test: &str, file: &str, text: &str) -> (TempDir, Store) {
        let dir = TempDir::new(test);
        fs::write(dir.path().join(file), text).unwrap();
        let store = Store::new(dir.path().to_path_buf());
        (dir, store)
    }

    /// Nothing in `dir` (a store folder or a session folder) was moved aside.
    fn assert_none_broken(dir: &Path) {
        let names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(
            names.iter().all(|name| !name.contains(".broken")),
            "{names:?}"
        );
    }

    /// The file `path` holds the JSON of `fixture`: every field of the file was read and written
    /// back.
    fn assert_written_back(path: &Path, fixture: &str) {
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert_eq!(
            json(&fs::read_to_string(path).unwrap()),
            json(fixture),
            "{}",
            path.display()
        );
    }

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_dictation_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/dictation_v1.json");
        let dir = TempDir::new("dictation-released");
        let store = Store::new(dir.path().to_path_buf());
        let path = store.session_dir(ID).unwrap().join(JSON);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, FIXTURE).unwrap();
        let loaded = store.load(ID).unwrap().unwrap();
        assert_eq!(
            (
                loaded.chunks.len(),
                loaded.versions.len(),
                loaded.gaps.len()
            ),
            (4, 2, 2)
        );
        assert!(loaded.waiting.is_some() && loaded.error.is_some() && loaded.recovered);
        assert!(loaded.edited_at.is_some() && loaded.continued.is_some());
        assert!(loaded.stopped_by.is_some() && !loaded.learned.is_empty());
        assert_eq!(loaded.quiet, None, "a file from before it was kept");
        assert_eq!(loaded.failure, None, "a file from before it was kept");
        assert_eq!(store.scan().unwrap().len(), 1);
        assert_none_broken(path.parent().unwrap());
        for failure in Failure::ALL.map(Some).into_iter().chain([None]) {
            let mut kept = loaded.clone();
            kept.failure = failure;
            store.save(&kept).unwrap();
            assert_eq!(store.load(ID).unwrap(), Some(kept));
        }
        assert_written_back(&path, FIXTURE);
    }

    #[test]
    fn why_a_dictation_is_quiet_is_in_its_file_and_only_then() {
        let dir = TempDir::new("dictation-quiet");
        let store = Store::new(dir.path().to_path_buf());
        for (quiet, saved) in [
            (None, None),
            (Some(Quiet::Stopped), Some("stopped")),
            (Some(Quiet::ReviewClosed), Some("review_closed")),
        ] {
            let mut d = fixture();
            d.quiet = quiet;
            store.save(&d).unwrap();
            assert_eq!(store.load(ID).unwrap(), Some(d));
            let text = fs::read_to_string(store.session_dir(ID).unwrap().join(JSON)).unwrap();
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(json.get("quiet").and_then(|q| q.as_str()), saved);
            assert_eq!(json.get("quiet").is_some(), saved.is_some());
        }
    }

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_state_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/state_v1.json");
        let (dir, store) = store_with("dictation-state-released", "state.json", FIXTURE);
        let state = store.load_state().unwrap();
        assert_eq!(state.last_language.as_deref(), Some("uk"));
        assert_none_broken(dir.path());
        store.save_state(&state).unwrap();
        assert_eq!(store.load_state().unwrap(), state);
        assert_written_back(&store.state_path(), FIXTURE);
    }

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_tags_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/tags_v1.json");
        let (dir, store) = store_with("dictation-tags-released", "tags.json", FIXTURE);
        let tags = store.load_tags().unwrap();
        assert_eq!(tags.len(), 3);
        assert_none_broken(dir.path());
        store.save_tags(&tags).unwrap();
        assert_eq!(store.load_tags().unwrap(), tags);
        assert_written_back(&store.tags_path(), FIXTURE);
    }

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_replacements_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/replacements_v1.json");
        let (dir, store) = store_with(
            "dictation-replacements-released",
            "replacements.json",
            FIXTURE,
        );
        let saved = store.load_replacements().unwrap();
        assert_eq!((saved.replacements.len(), saved.builtin_off.len()), (3, 2));
        assert_none_broken(dir.path());
        store.save_replacements(&saved).unwrap();
        assert_eq!(store.load_replacements().unwrap(), saved);
        assert_written_back(&store.replacements_path(), FIXTURE);
    }

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_voice_phrases_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/voice_phrases_v1.json");
        let (dir, store) = store_with("dictation-phrases-released", "voice_phrases.json", FIXTURE);
        let phrases = store.load_voice_phrases().unwrap();
        assert_eq!(phrases.len(), 6);
        assert_none_broken(dir.path());
        store.save_voice_phrases(&phrases).unwrap();
        assert_eq!(store.load_voice_phrases().unwrap(), phrases);
        assert_written_back(&store.voice_phrases_path(), FIXTURE);
    }

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_voice_commands_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/voice_commands_v1.json");
        let (dir, store) = store_with(
            "dictation-commands-released",
            "voice_commands.json",
            FIXTURE,
        );
        let commands = store.load_voice_commands().unwrap();
        assert_eq!(commands.len(), 3);
        assert_none_broken(dir.path());
        store.save_voice_commands(&commands).unwrap();
        assert_eq!(store.load_voice_commands().unwrap(), commands);
        assert_written_back(&store.voice_commands_path(), FIXTURE);
    }

    /// A version bump of this store needs a migration path first.
    #[test]
    fn an_actions_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/actions_v1.json");
        let (dir, store) = store_with("dictation-actions-released", "actions.json", FIXTURE);
        let saved = store.load_actions().unwrap();
        assert_eq!((saved.own.len(), saved.overrides.len()), (2, 1));
        assert_none_broken(dir.path());
        store.save_actions(&saved).unwrap();
        assert_eq!(store.load_actions().unwrap(), saved);
        assert_written_back(&store.actions_path(), FIXTURE);
    }

    #[test]
    fn the_file_is_written_byte_for_byte_and_is_the_owners_only() {
        let dir = TempDir::new("dictation-fixture");
        let store = Store::new(dir.path().join("dictation"));
        store.save(&fixture()).unwrap();
        let path = store.session_dir(ID).unwrap().join(JSON);
        assert_eq!(fs::read_to_string(&path).unwrap(), FIXTURE);
        assert_mode(&path, 0o600);
        assert_mode(&store.session_dir(ID).unwrap(), 0o700);
        assert_mode(&dir.path().join("dictation").join(SESSIONS), 0o700);
        fs::write(&path, FIXTURE).unwrap();
        assert_eq!(store.load(ID).unwrap(), Some(fixture()));
    }

    #[test]
    fn a_file_from_before_edits_loads_unedited_and_an_edit_is_written_only_once_made() {
        let dir = TempDir::new("dictation-edited");
        let store = Store::new(dir.path().join("dictation"));
        store.save(&fixture()).unwrap();
        assert!(!FIXTURE.contains("edited_at"));
        assert_eq!(store.load(ID).unwrap().unwrap().edited_at, None);
        let mut d = crate::testing::in_state(dictation::State::Done);
        d.edit("Mine.", 42).unwrap();
        store.save(&d).unwrap();
        assert!(
            fs::read_to_string(store.session_dir(&d.id).unwrap().join(JSON))
                .unwrap()
                .contains("\"edited_at\": 42")
        );
        assert_eq!(store.load(&d.id).unwrap(), Some(d));
    }

    #[test]
    fn every_state_round_trips() {
        use dictation::State;
        let dir = TempDir::new("dictation-states");
        let store = Store::new(dir.path().to_path_buf());
        assert_eq!(store.load(ID).unwrap(), None, "no file yet");
        for state in [
            State::Recording,
            State::Pending,
            State::Transcribing,
            State::Done,
            State::Failed,
        ] {
            let d = crate::testing::in_state(state);
            store.save(&d).unwrap();
            assert_eq!(store.load(&d.id).unwrap(), Some(d));
        }
    }

    #[test]
    fn a_broken_or_newer_file_is_moved_aside_with_the_whole_message() {
        let dir = TempDir::new("dictation-broken");
        let store = Store::new(dir.path().to_path_buf());
        let session = store.session_dir(ID).unwrap();
        fs::create_dir_all(&session).unwrap();
        let path = session.join(JSON);
        let shown = path.display().to_string();
        let newer = FIXTURE.replace("\"version\": 1", "\"version\": 2");
        fs::write(&path, &newer).unwrap();
        assert_eq!(
            format!("{:#}", store.load(ID).unwrap_err()),
            format!("moved to {shown}.broken: broken {shown}: unknown dictation version 2")
        );
        assert_eq!(
            fs::read_to_string(session.join("dictation.json.broken")).unwrap(),
            newer
        );
        fs::write(&path, br#"{"version":1}"#).unwrap();
        assert!(
            format!("{:#}", store.load(ID).unwrap_err()).starts_with(&format!(
                "moved to {shown}.broken.1: broken {shown}: invalid dictation: "
            ))
        );
        assert_eq!(store.load(ID).unwrap(), None);
    }

    #[test]
    fn the_scan_finds_each_folder_oldest_first_and_skips_what_is_not_a_session() {
        let dir = TempDir::new("dictation-scan");
        let store = Store::new(dir.path().to_path_buf());
        assert!(store.scan().unwrap().is_empty(), "no sessions folder");
        let older = "20261124T000000-0001";
        let mut first = fixture();
        first.id = older.into();
        store.save(&first).unwrap();
        write_wav(&store.audio_path(older).unwrap(), 1_600);
        store.save(&fixture()).unwrap();
        let wav_only = "20261126T000000-0002";
        write_wav(&store.audio_path(wav_only).unwrap(), 0);
        let broken = "20261127T000000-0003";
        let broken_dir = store.session_dir(broken).unwrap();
        fs::create_dir_all(&broken_dir).unwrap();
        fs::write(broken_dir.join(JSON), b"{").unwrap();
        fs::write(broken_dir.join(AUDIO), b"not a wav").unwrap();
        let sessions = dir.path().join(SESSIONS);
        fs::create_dir_all(sessions.join("notes")).unwrap();
        fs::write(
            sessions.join("20261128T000000-0004"),
            b"a file, not a folder",
        )
        .unwrap();
        #[cfg(unix)]
        toolcrab_core::testing::symlink(&broken_dir, sessions.join("20261129T000000-0005"));

        let found = store.scan().unwrap();
        let ids: Vec<&str> = found.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, [older, ID, wav_only, broken]);
        assert_eq!(
            (found[0].wav.clone(), found[0].dictation.as_ref()),
            (Wav::Samples(1_600), Some(&first))
        );
        assert_eq!(
            (found[1].wav.clone(), found[1].error.clone()),
            (Wav::Missing, None)
        );
        assert_eq!(
            (found[2].wav.clone(), found[2].dictation.clone()),
            (Wav::Samples(0), None)
        );
        assert!(found[3].dictation.is_none());
        assert!(
            found[3]
                .error
                .as_deref()
                .unwrap()
                .contains("not a dictation file"),
            "{:?}",
            found[3].error
        );
        assert!(matches!(found[3].wav, Wav::Broken(_)));
        assert!(broken_dir.join("dictation.json.broken").exists());
    }

    #[test]
    fn a_broken_copy_is_reported_at_the_start_that_moved_it_and_every_later_one() {
        use super::super::recovery::{Decision, decide};
        let dir = TempDir::new("dictation-broken-later");
        let store = Store::new(dir.path().to_path_buf());
        let session = store.session_dir(ID).unwrap();
        write_wav(&store.audio_path(ID).unwrap(), 0);
        fs::write(session.join(JSON), b"{").unwrap();
        for start in ["moved now", "moved before"] {
            let found = store.scan().unwrap().remove(0);
            assert!(found.broken_copy, "{start}");
            assert_eq!(found.error.is_some(), start == "moved now");
            assert_eq!(decide(found), Decision::Skip, "{start}");
        }
        fs::remove_file(session.join("dictation.json.broken")).unwrap();
        let found = store.scan().unwrap().remove(0);
        assert!(!found.broken_copy);
        assert_eq!(decide(found), Decision::Remove, "an empty wav alone");
    }

    #[test]
    fn delete_removes_the_whole_folder_and_refuses_what_is_not_an_id() {
        let dir = TempDir::new("dictation-delete");
        let store = Store::new(dir.path().to_path_buf());
        store.save(&fixture()).unwrap();
        write_wav(&store.audio_path(ID).unwrap(), 10);
        store.delete(ID).unwrap();
        assert!(!store.session_dir(ID).unwrap().exists());
        store.delete(ID).unwrap();
        fs::write(dir.path().join("keep"), b"x").unwrap();
        for wrong in ["..", "", "../keep", "20261125T142233-7f3a/.."] {
            assert!(store.delete(wrong).is_err(), "{wrong:?}");
            assert!(store.audio_path(wrong).is_err());
        }
        assert!(dir.path().join("keep").exists());
        let mut odd = fixture();
        odd.id = "../escape".into();
        assert!(store.save(&odd).is_err());
    }

    #[test]
    fn the_state_file_round_trips_and_starts_empty() {
        let dir = TempDir::new("dictation-state");
        let store = Store::new(dir.path().to_path_buf());
        assert_eq!(store.load_state().unwrap(), Remembered::default());
        let remembered = Remembered {
            last_language: Some("uk".into()),
        };
        store.save_state(&remembered).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("state.json")).unwrap(),
            "{\n  \"version\": 1,\n  \"last_language\": \"uk\"\n}"
        );
        assert_eq!(store.load_state().unwrap(), remembered);
        fs::write(dir.path().join("state.json"), b"[]").unwrap();
        assert!(format!("{:#}", store.load_state().unwrap_err()).contains("moved to"));
        assert_eq!(store.load_state().unwrap(), Remembered::default());
    }

    #[test]
    fn the_tags_file_round_trips_and_is_none_without_one() {
        let dir = TempDir::new("dictation-tags");
        let store = Store::new(dir.path().to_path_buf());
        assert_eq!(store.load_tags().unwrap(), []);
        let tags = vec![
            Tag {
                id: "t7f3a".into(),
                name: "Работа".into(),
                created_at: STARTED,
            },
            Tag {
                id: "t0001".into(),
                name: "ideas".into(),
                created_at: 1,
            },
        ];
        store.save_tags(&tags).unwrap();
        let path = dir.path().join("tags.json");
        assert_mode(&path, 0o600);
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with("{\n  \"version\": 1,\n  \"tags\": ["),
            "{text}"
        );
        assert_eq!(store.load_tags().unwrap(), tags);
        store.save_tags(&[]).unwrap();
        assert_eq!(store.load_tags().unwrap(), []);
    }

    #[test]
    fn a_broken_tags_file_is_moved_aside_and_the_dictations_stay() {
        let dir = TempDir::new("dictation-tags-broken");
        let store = Store::new(dir.path().to_path_buf());
        let mut d = fixture();
        d.labels = vec!["t7f3a".into()];
        store.save(&d).unwrap();
        let path = dir.path().join("tags.json");
        fs::write(&path, b"{\"version\":1,\"tags\":7}").unwrap();
        let error = format!("{:#}", store.load_tags().unwrap_err());
        assert!(
            error.contains("moved to") && error.contains("invalid dictation tags"),
            "{error}"
        );
        assert!(dir.path().join("tags.json.broken").exists(), "kept aside");
        assert!(!path.exists());
        assert_eq!(store.load_tags().unwrap(), [], "starts empty");
        assert_eq!(
            store.load(ID).unwrap(),
            Some(d),
            "the dictation keeps its ids"
        );
    }

    #[test]
    fn the_replacements_file_round_trips_in_order_and_survives_breaking() {
        let dir = TempDir::new("dictation-replacements");
        let store = Store::new(dir.path().to_path_buf());
        assert_eq!(
            store.load_replacements().unwrap(),
            SavedReplacements::default()
        );
        let list = SavedReplacements {
            replacements: vec![
                Replacement {
                    heard: "клод код".into(),
                    written: "Claude Code".into(),
                },
                Replacement {
                    heard: "эм".into(),
                    written: String::new(),
                },
            ],
            builtin_off: vec!["гитхап".into(), "клод кот".into()],
        };
        store.save_replacements(&list).unwrap();
        let path = dir.path().join("replacements.json");
        assert_mode(&path, 0o600);
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with("{\n  \"version\": 1,\n  \"replacements\": ["),
            "{text}"
        );
        assert_eq!(store.load_replacements().unwrap(), list);
        fs::write(&path, b"{\"version\":1,\"replacements\":[{\"heard\":1}]}").unwrap();
        let error = format!("{:#}", store.load_replacements().unwrap_err());
        assert!(
            error.contains("moved to") && error.contains("invalid dictation replacements"),
            "{error}"
        );
        assert!(dir.path().join("replacements.json.broken").exists());
        assert_eq!(
            store.load_replacements().unwrap(),
            SavedReplacements::default(),
            "starts empty"
        );
        store.save_replacements(&list).unwrap();
        assert_eq!(store.load_replacements().unwrap(), list, "written again");
    }

    #[test]
    fn a_replacements_file_from_before_the_built_in_pairs_loads() {
        let dir = TempDir::new("dictation-replacements-v1");
        let store = Store::new(dir.path().to_path_buf());
        let old = "{\n  \"version\": 1,\n  \"replacements\": [\n    {\n      \"heard\": \"клод код\",\n      \"written\": \"Claude Code\"\n    }\n  ]\n}\n";
        fs::write(dir.path().join("replacements.json"), old).unwrap();
        let saved = store.load_replacements().unwrap();
        assert_eq!(
            saved.replacements,
            [Replacement {
                heard: "клод код".into(),
                written: "Claude Code".into(),
            }]
        );
        assert_eq!(
            saved.builtin_off,
            Vec::<String>::new(),
            "nothing switched off"
        );
        assert!(!dir.path().join("replacements.json.broken").exists());
    }

    #[test]
    fn voice_phrases_are_saved_loaded_and_a_broken_file_is_moved_aside() {
        use crate::voice::Command;
        let dir = TempDir::new("dictation-voice-phrases");
        let store = Store::new(dir.path().to_path_buf());
        assert_eq!(
            store.load_voice_phrases().unwrap(),
            [],
            "none without a file"
        );
        let phrases = [
            UserPhrase {
                command: Command::Stop,
                phrase: "that will do".into(),
            },
            UserPhrase {
                command: Command::DeleteLast,
                phrase: "убери это".into(),
            },
        ];
        store.save_voice_phrases(&phrases).unwrap();
        let path = dir.path().join("voice_phrases.json");
        assert_mode(&path, 0o600);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"command\": \"delete_last\""), "{text}");
        assert_eq!(store.load_voice_phrases().unwrap(), phrases);
        let unknown = r#"{"version":1,"phrases":[{"command":"pause","phrase":"x y"}]}"#;
        for broken in [unknown, "not json", r#"{"version":9,"phrases":[]}"#] {
            fs::write(&path, broken).unwrap();
            let error = format!("{:#}", store.load_voice_phrases().unwrap_err());
            assert!(error.contains("moved to"), "{broken}: {error}");
            assert_eq!(store.load_voice_phrases().unwrap(), [], "starts empty");
        }
        assert!(dir.path().join("voice_phrases.json.broken").exists());
        store.save_voice_phrases(&phrases).unwrap();
        assert_eq!(
            store.load_voice_phrases().unwrap(),
            phrases,
            "written again"
        );
    }

    #[test]
    fn a_dictation_file_without_labels_loads_with_none() {
        let dir = TempDir::new("dictation-no-labels");
        let store = Store::new(dir.path().to_path_buf());
        let session = store.session_dir(ID).unwrap();
        fs::create_dir_all(&session).unwrap();
        let old = FIXTURE.replace("  \"labels\": [],\n", "");
        assert!(!old.contains("labels"));
        fs::write(session.join(JSON), old).unwrap();
        assert_eq!(store.load(ID).unwrap(), Some(fixture()));
    }

    #[test]
    fn chunks_from_before_voice_commands_load_unmarked_and_marks_are_written_only_once_made() {
        use crate::voice::Command;
        let dir = TempDir::new("dictation-marks");
        let store = Store::new(dir.path().join("dictation"));
        assert!(!FIXTURE.contains("mark"));
        store.save(&fixture()).unwrap();
        let old = store.load(ID).unwrap().unwrap();
        assert_eq!(old.chunks[0].mark, None);
        let mut d = crate::testing::in_state(dictation::State::Transcribing);
        d.append(chunk(0, 10, "One.")).unwrap();
        d.command(chunk(10, 20, "New line."), Command::NewLine)
            .unwrap();
        d.append(chunk(20, 30, "Two.")).unwrap();
        d.command(chunk(30, 40, "Delete that."), Command::DeleteLast)
            .unwrap();
        store.save(&d).unwrap();
        let json = fs::read_to_string(store.session_dir(&d.id).unwrap().join(JSON)).unwrap();
        assert!(
            json.contains("\"mark\": {\n        \"command\": \"new_line\"\n      }"),
            "{json}"
        );
        assert!(json.contains("\"mark\": \"deleted\""), "{json}");
        assert_eq!(
            json.matches("\"mark\"").count(),
            3,
            "the first chunk has none"
        );
        let loaded = store.load(&d.id).unwrap().unwrap();
        assert_eq!(
            (loaded.text.as_str(), loaded.joined()),
            ("One.", "One.".into())
        );
        assert_eq!(loaded, d);
    }

    #[test]
    fn the_actions_are_saved_loaded_and_a_broken_file_is_moved_aside() {
        use crate::actions::{self, AS_PROMPT};
        let dir = TempDir::new("dictation-actions");
        let store = Store::new(dir.path().to_path_buf());
        assert_eq!(
            store.load_actions().unwrap(),
            SavedActions::default(),
            "no file"
        );
        let mut saved = SavedActions::default();
        actions::add(&mut saved, actions::new_id(1), "Formal", "Make it formal.").unwrap();
        actions::update(&mut saved, AS_PROMPT, None, Some("Mine in {LANG}.")).unwrap();
        store.save_actions(&saved).unwrap();
        let path = dir.path().join("actions.json");
        assert_mode(&path, 0o600);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .starts_with("{\n  \"version\": 1,")
        );
        assert_eq!(store.load_actions().unwrap(), saved);
        fs::write(&path, b"{\"version\":1}").unwrap();
        assert_eq!(
            store.load_actions().unwrap(),
            SavedActions::default(),
            "both lists may lack"
        );
        fs::write(&path, b"{\"version\":1,\"own\":[{\"id\":1}]}").unwrap();
        let error = format!("{:#}", store.load_actions().unwrap_err());
        assert!(
            error.contains("moved to") && error.contains("invalid text actions"),
            "{error}"
        );
        assert!(dir.path().join("actions.json.broken").exists());
        assert_eq!(store.load_actions().unwrap(), SavedActions::default());
    }

    #[test]
    fn versions_are_written_only_once_there_and_round_trip() {
        let dir = TempDir::new("dictation-versions");
        let store = Store::new(dir.path().to_path_buf());
        let mut d = crate::testing::in_state(dictation::State::Done);
        d.edit("First.", 5).unwrap();
        store.save(&d).unwrap();
        let path = store.session_dir(&d.id).unwrap().join(JSON);
        assert!(!fs::read_to_string(&path).unwrap().contains("versions"));
        d.rewrite("Second.", "clean_up", None, 9).unwrap();
        store.save(&d).unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("\"versions\": [")
        );
        assert_eq!(store.load(&d.id).unwrap(), Some(d));
    }
}
