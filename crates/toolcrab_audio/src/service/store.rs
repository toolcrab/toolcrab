//! Remembered app volumes: `<dir>/volumes.json`, keyed by bundle id. Apps at 100 % and not
//! muted are not stored.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use toolcrab_core::write_atomically;

use super::volume::Setting;

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct VolumesFile {
    version: u32,
    apps: BTreeMap<String, Setting>,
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
    /// unknown version) is renamed to `volumes.json.broken` and reported; the caller starts
    /// empty.
    pub fn load(&self) -> Result<BTreeMap<String, Setting>> {
        let path = self.path();
        let loaded = match fs::read(&path) {
            Ok(bytes) => parse(&bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeMap::new());
            }
            Err(error) => Err(anyhow::Error::from(error).context("cannot read the file")),
        };
        let error = match loaded {
            Ok(settings) => return Ok(settings),
            Err(error) => error.context(format!("broken {}", path.display())),
        };
        let broken = self.dir.join("volumes.json.broken");
        match fs::rename(&path, &broken) {
            Ok(()) => Err(error.context(format!("moved to {}", broken.display()))),
            Err(rename_error) => {
                Err(error.context(format!("cannot move it aside: {rename_error}")))
            }
        }
    }

    /// Replaces the file with `settings`, leaving out default ones.
    pub fn save(&self, settings: &BTreeMap<String, Setting>) -> Result<()> {
        let apps = settings
            .iter()
            .filter(|(_, setting)| !setting.is_default())
            .map(|(app, setting)| (app.clone(), *setting))
            .collect();
        let file = VolumesFile {
            version: VERSION,
            apps,
        };
        write_atomically(&self.path(), &serde_json::to_vec_pretty(&file)?)
    }

    #[cfg(test)]
    pub(crate) fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

fn parse(bytes: &[u8]) -> Result<BTreeMap<String, Setting>> {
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
    Ok(file
        .apps
        .into_iter()
        .map(|(app, setting)| (app, Setting::new(i64::from(setting.volume), setting.muted)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempDir;

    fn settings(pairs: &[(&str, u16, bool)]) -> BTreeMap<String, Setting> {
        pairs
            .iter()
            .map(|&(app, volume, muted)| (app.to_string(), Setting { volume, muted }))
            .collect()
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
}
