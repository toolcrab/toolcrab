//! Remembered app volumes and balances: `<dir>/volumes.json`, keyed by bundle id. Apps at
//! 100 %, not muted and at the centre are not stored.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use toolcrab_core::{move_aside, write_atomically};

use super::volume::{Route, Setting};

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct VolumesFile {
    version: u32,
    apps: BTreeMap<String, Setting>,
    /// The output device chosen per app (absent in older files).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    outputs: BTreeMap<String, Route>,
}

/// What `volumes.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Saved {
    pub apps: BTreeMap<String, Setting>,
    pub outputs: BTreeMap<String, Route>,
}

/// Reads and writes `volumes.json` in one directory.
#[derive(Debug, Clone)]
pub struct VolumeStore {
    dir: PathBuf,
}

impl VolumeStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("volumes.json")
    }

    /// The stored settings. A missing file gives none. A broken file (unreadable, not JSON,
    /// unknown version) is renamed to `volumes.json.broken` (`.broken.1`, … when taken) and reported; the caller starts
    /// empty.
    /// The stored volumes (see `load_all`).
    pub fn load(&self) -> Result<BTreeMap<String, Setting>> {
        self.load_all().map(|saved| saved.apps)
    }

    /// The stored volumes and output choices. A missing file gives none. A broken file
    /// (unreadable, not JSON, unknown version) is renamed to `volumes.json.broken` (`.broken.1`, … when taken) and
    /// reported; the caller starts empty.
    pub fn load_all(&self) -> Result<Saved> {
        let path = self.path();
        let loaded = match fs::read(&path) {
            Ok(bytes) => parse(&bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Saved::default());
            }
            Err(error) => Err(anyhow::Error::from(error).context("cannot read the file")),
        };
        let error = match loaded {
            Ok(settings) => return Ok(settings),
            Err(error) => error.context(format!("broken {}", path.display())),
        };
        match move_aside(&path) {
            Ok(broken) => Err(error.context(format!("moved to {}", broken.display()))),
            Err(rename_error) => {
                Err(error.context(format!("cannot move it aside: {rename_error}")))
            }
        }
    }

    /// Replaces the file with `settings`, leaving out default ones.
    pub fn save(&self, settings: &BTreeMap<String, Setting>) -> Result<()> {
        self.save_all(settings, &BTreeMap::new())
    }

    /// Replaces the file with `settings` (leaving out default ones) and the output choices.
    pub fn save_all(
        &self,
        settings: &BTreeMap<String, Setting>,
        outputs: &BTreeMap<String, Route>,
    ) -> Result<()> {
        let apps = settings
            .iter()
            .filter(|(_, setting)| !setting.is_default())
            .map(|(app, setting)| (app.clone(), *setting))
            .collect();
        let file = VolumesFile {
            version: VERSION,
            apps,
            outputs: outputs.clone(),
        };
        write_atomically(&self.path(), &serde_json::to_vec_pretty(&file)?)
    }

    #[cfg(test)]
    pub(crate) fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

fn parse(bytes: &[u8]) -> Result<Saved> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let Version { version } = serde_json::from_slice(bytes).context("not a volumes file")?;
    if version != VERSION {
        bail!("unknown volumes file version {version}");
    }
    let file: VolumesFile = serde_json::from_slice(bytes).context("invalid volumes")?;
    // An out-of-range value written by hand is brought back into range.
    Ok(Saved {
        apps: file
            .apps
            .into_iter()
            .map(|(app, setting)| (app, setting.with_volume(i64::from(setting.volume))))
            .collect(),
        outputs: file.outputs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempDir;

    fn settings(pairs: &[(&str, u16, bool)]) -> BTreeMap<String, Setting> {
        pairs
            .iter()
            .map(|&(app, volume, muted)| (app.to_string(), Setting::new(i64::from(volume), muted)))
            .collect()
    }

    #[test]
    fn output_choices_round_trip_and_older_files_have_none() {
        let dir = TempDir::new("vol-outputs");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let outputs: BTreeMap<String, Route> = [(
            "com.example.player".to_string(),
            Route {
                uid: "device-1".into(),
                name: "Desk speakers".into(),
            },
        )]
        .into();
        store
            .save_all(&settings(&[("a", 50, false)]), &outputs)
            .unwrap();
        let saved = store.load_all().unwrap();
        assert_eq!(saved.outputs, outputs);
        assert_eq!(saved.apps, settings(&[("a", 50, false)]));
        std::fs::write(
            dir.path().join("volumes.json"),
            br#"{"version":1,"apps":{}}"#,
        )
        .unwrap();
        assert!(
            store.load_all().unwrap().outputs.is_empty(),
            "an older file"
        );
        store.save(&BTreeMap::new()).unwrap();
        let text = std::fs::read_to_string(dir.path().join("volumes.json")).unwrap();
        assert!(!text.contains("outputs"), "no key without choices");
    }

    #[test]
    fn missing_file_and_missing_directory_load_empty() {
        let dir = TempDir::new("vol-missing");
        assert_eq!(
            VolumeStore::new(dir.path().to_path_buf()).load().unwrap(),
            BTreeMap::new()
        );
        assert_eq!(
            VolumeStore::new(dir.path().join("nope")).load().unwrap(),
            BTreeMap::new()
        );
    }

    #[test]
    fn save_then_load_drops_default_entries() {
        let dir = TempDir::new("vol-round-trip");
        let store = VolumeStore::new(dir.path().join("audio"));
        let all = settings(&[
            ("a", 20, false),
            ("b", 100, false),
            ("c", 150, true),
            ("d", 100, true),
        ]);
        store.save(&all).unwrap();
        assert_eq!(
            store.load().unwrap(),
            settings(&[("a", 20, false), ("c", 150, true), ("d", 100, true)])
        );
    }

    #[test]
    fn saved_file_has_version_1_and_bundle_id_keys() {
        let dir = TempDir::new("vol-format");
        let store = VolumeStore::new(dir.path().to_path_buf());
        store
            .save(&settings(&[("com.google.Chrome", 20, false)]))
            .unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "version": 1, "apps": { "com.google.Chrome": { "volume": 20, "muted": false } } })
        );
    }

    #[test]
    fn saving_only_defaults_writes_an_empty_list() {
        let dir = TempDir::new("vol-empty");
        let store = VolumeStore::new(dir.path().to_path_buf());
        store.save(&settings(&[("a", 100, false)])).unwrap();
        assert_eq!(store.load().unwrap(), BTreeMap::new());
    }

    #[test]
    fn out_of_range_volume_in_the_file_is_clamped() {
        let dir = TempDir::new("vol-range");
        let store = VolumeStore::new(dir.path().to_path_buf());
        fs::write(
            store.path(),
            r#"{"version":1,"apps":{"a":{"volume":999,"muted":false}}}"#,
        )
        .unwrap();
        assert_eq!(store.load().unwrap(), settings(&[("a", 200, false)]));
    }

    #[test]
    fn balances_round_trip_and_the_centre_is_not_written() {
        let dir = TempDir::new("vol-balance");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let mut all = settings(&[("a", 100, false), ("b", 50, false), ("c", 100, false)]);
        all.insert("a".into(), Setting::new(100, false).with_balance(-30));
        all.insert("b".into(), Setting::new(50, false).with_balance(100));
        store.save(&all).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.len(), 2, "c is the default");
        assert_eq!(loaded["a"].balance, -30, "off centre alone is stored");
        assert_eq!(loaded["b"], Setting::new(50, false).with_balance(100));
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
        assert_eq!(json["apps"]["a"]["balance"], -30);
        store.save(&settings(&[("d", 50, false)])).unwrap();
        let text = fs::read_to_string(store.path()).unwrap();
        assert!(!text.contains("balance"), "no key at the centre: {text}");
    }

    #[test]
    fn missing_or_bad_stored_balances_are_the_centre_or_brought_into_range() {
        let dir = TempDir::new("vol-balance-bad");
        let store = VolumeStore::new(dir.path().to_path_buf());
        fs::write(
            store.path(),
            r#"{"version":1,"apps":{
                "none":{"volume":50,"muted":false},
                "text":{"volume":50,"muted":false,"balance":"left"},
                "null":{"volume":50,"muted":false,"balance":null},
                "list":{"volume":50,"muted":false,"balance":[1]},
                "high":{"volume":50,"muted":false,"balance":250},
                "low":{"volume":50,"muted":false,"balance":-1e30},
                "near":{"volume":50,"muted":false,"balance":3},
                "frac":{"volume":50,"muted":false,"balance":-20.6}
            }}"#,
        )
        .unwrap();
        let loaded = store.load().unwrap();
        let balance = |app: &str| loaded[app].balance;
        for app in ["none", "text", "null", "list", "near"] {
            assert_eq!(balance(app), 0, "{app}");
        }
        assert_eq!(balance("high"), 100);
        assert_eq!(balance("low"), -100);
        assert_eq!(balance("frac"), -21);
        assert_eq!(loaded["text"].volume, 50, "the rest of the entry stays");
    }

    fn assert_broken(name: &str, content: &[u8], message: &str) {
        let dir = TempDir::new(name);
        let store = VolumeStore::new(dir.path().to_path_buf());
        fs::write(store.path(), content).unwrap();
        let error = store.load().unwrap_err();
        assert!(format!("{error:#}").contains(message), "{name}: {error:#}");
        assert!(!store.path().exists(), "{name}: original still there");
        assert_eq!(
            fs::read(store.dir().join("volumes.json.broken")).unwrap(),
            content,
            "{name}"
        );
    }

    #[test]
    fn broken_files_are_moved_aside() {
        assert_broken("vol-garbage", b"{oops", "not a volumes file");
        assert_broken("vol-empty-file", b"", "not a volumes file");
        assert_broken(
            "vol-version",
            br#"{"version":2,"apps":{}}"#,
            "unknown volumes file version 2",
        );
        assert_broken(
            "vol-bad-entry",
            br#"{"version":1,"apps":{"a":{"volume":"loud"}}}"#,
            "invalid volumes",
        );
        assert_broken(
            "vol-negative",
            br#"{"version":1,"apps":{"a":{"volume":-5,"muted":false}}}"#,
            "invalid volumes",
        );
    }

    #[test]
    fn unreadable_file_is_moved_aside() {
        let dir = TempDir::new("vol-unreadable");
        let store = VolumeStore::new(dir.path().to_path_buf());
        fs::create_dir(store.path()).unwrap();
        let error = store.load().unwrap_err();
        assert!(
            format!("{error:#}").contains("cannot read the file"),
            "{error:#}"
        );
        assert!(store.dir().join("volumes.json.broken").is_dir());
    }

    #[test]
    fn a_later_broken_file_never_replaces_an_earlier_broken_copy() {
        let dir = TempDir::new("vol-broken-twice");
        let store = VolumeStore::new(dir.path().to_path_buf());
        for content in [b"one", b"two"] {
            fs::write(store.path(), content).unwrap();
            store.load().unwrap_err();
        }
        let copy = |name: &str| fs::read(store.dir().join(name)).unwrap();
        assert_eq!(copy("volumes.json.broken"), b"one");
        assert_eq!(copy("volumes.json.broken.1"), b"two");
    }
}
