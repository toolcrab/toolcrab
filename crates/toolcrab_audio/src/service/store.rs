//! Remembered app volumes, balances and equalizers (a preset, a custom curve or points):
//! `<dir>/volumes.json`, keyed by the text form of each app's `AppId` (the bundle id on macOS),
//! and the master equalizer and the user's own presets at the top. Apps at 100 %, not muted, at the centre, following the
//! master equalizer and without a custom curve or points are not stored.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use toolcrab_core::VersionedFile;

use toolcrab_platform::equalizer::BANDS;

use super::points::EqPoints;
use super::presets::Presets;
use super::volume::{
    EqChoice, EqSetting, Route, Setting, choice_id, is_flat, is_zero_curve, lenient_choice,
    lenient_curve,
};

const FILE: VersionedFile = VersionedFile {
    version: 1,
    not_this_file: "not a volumes file",
    unknown_version: "unknown volumes file version",
    invalid: "invalid volumes",
};

#[derive(Serialize, Deserialize)]
struct VolumesFile {
    version: u32,
    apps: BTreeMap<String, Setting>,
    /// The output device chosen per app (absent in older files).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    outputs: BTreeMap<String, Route>,
    /// The master equalizer's id, as an app's; absent (older files,
    /// flat) and an unknown id are the flat preset.
    #[serde(
        default,
        skip_serializing_if = "is_flat",
        serialize_with = "choice_id",
        deserialize_with = "lenient_choice"
    )]
    master_equalizer: EqChoice,
    /// The master's custom curve, kept while a preset plays; absent and unreadable: all zeros.
    #[serde(
        default,
        skip_serializing_if = "is_zero_curve",
        deserialize_with = "lenient_curve"
    )]
    master_equalizer_custom: [i8; BANDS],
    /// The master's points, kept while anything else plays; absent: none.
    #[serde(default, skip_serializing_if = "EqPoints::is_empty")]
    master_equalizer_points: EqPoints,
    /// The user's own presets; absent: none.
    #[serde(default, skip_serializing_if = "Presets::is_empty")]
    equalizer_presets: Presets,
}

/// What `volumes.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Saved {
    pub apps: BTreeMap<String, Setting>,
    pub outputs: BTreeMap<String, Route>,
    pub master_equalizer: EqSetting,
    pub presets: Presets,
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

    /// The stored volumes (see `load_all`).
    pub fn load(&self) -> Result<BTreeMap<String, Setting>> {
        self.load_all().map(|saved| saved.apps)
    }

    /// The stored volumes and output choices. A missing file gives none. A broken file
    /// (unreadable, not JSON, unknown version) is renamed to `volumes.json.broken` (`.broken.1`,
    /// … when taken) and reported; the caller starts empty.
    pub fn load_all(&self) -> Result<Saved> {
        let saved = FILE.load(&self.path(), |file: VolumesFile| Ok(saved_of(file)))?;
        Ok(saved.unwrap_or_default())
    }

    /// The stored master equalizer, only looked at: a missing or broken file is `None` and
    /// stays where it is.
    pub fn peek_master(&self) -> Option<EqSetting> {
        let file: VolumesFile = serde_json::from_slice(&std::fs::read(self.path()).ok()?).ok()?;
        (file.version == FILE.version).then(|| saved_of(file).master_equalizer)
    }

    /// Replaces the file with `settings`, leaving out default ones.
    pub fn save(&self, settings: &BTreeMap<String, Setting>) -> Result<()> {
        self.save_all(
            settings,
            &BTreeMap::new(),
            EqSetting::default(),
            &Presets::default(),
        )
    }

    /// Replaces the file with `settings` (leaving out default ones), the output choices, the
    /// master equalizer and the user's own presets.
    pub fn save_all(
        &self,
        settings: &BTreeMap<String, Setting>,
        outputs: &BTreeMap<String, Route>,
        master: EqSetting,
        presets: &Presets,
    ) -> Result<()> {
        let apps = settings
            .iter()
            .filter(|(_, setting)| !setting.is_default())
            .map(|(app, setting)| (app.clone(), *setting))
            .collect();
        let file = VolumesFile {
            version: FILE.version,
            apps,
            outputs: outputs.clone(),
            master_equalizer: master.choice,
            master_equalizer_custom: master.custom,
            master_equalizer_points: master.points,
            equalizer_presets: presets.clone(),
        };
        FILE.save(&self.path(), &file)
    }

    #[cfg(test)]
    pub(crate) fn dir(&self) -> &std::path::Path {
        &self.dir
    }
}

fn saved_of(file: VolumesFile) -> Saved {
    let presets = file.equalizer_presets;
    // An out-of-range value written by hand is brought back into range.
    let app = |setting: Setting| Setting {
        equalizer: setting.equalizer.and_then(|choice| presets.resolve(choice)),
        ..setting.with_volume(i64::from(setting.volume))
    };
    Saved {
        apps: file
            .apps
            .into_iter()
            .map(|(key, setting)| (key, app(setting)))
            .collect(),
        outputs: file.outputs,
        master_equalizer: EqSetting {
            choice: presets.resolve(file.master_equalizer).unwrap_or_default(),
            custom: file.master_equalizer_custom,
            points: file.master_equalizer_points,
        },
        presets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::points::EqPoint;
    use crate::tests::TempDir;
    use std::fs;
    use toolcrab_core::testing::assert_mode;
    #[cfg(unix)]
    use toolcrab_core::testing::set_mode;
    use toolcrab_platform::equalizer::{EqBand, EqPreset};

    fn settings(pairs: &[(&str, u16, bool)]) -> BTreeMap<String, Setting> {
        pairs
            .iter()
            .map(|&(app, volume, muted)| (app.to_string(), Setting::new(i64::from(volume), muted)))
            .collect()
    }

    /// A version bump of this store needs a migration path first.
    #[test]
    fn a_file_written_by_a_release_still_loads() {
        const FIXTURE: &str = include_str!("fixtures/volumes_v1.json");
        let dir = TempDir::new("vol-released");
        let store = VolumeStore::new(dir.path().to_path_buf());
        fs::write(dir.path().join("volumes.json"), FIXTURE).unwrap();
        let saved = store.load_all().unwrap();
        assert_eq!((saved.apps.len(), saved.outputs.len()), (4, 2));
        assert_eq!(saved.apps["com.example.music"].balance, -60);
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(names.len(), 1, "no .broken file");
        store
            .save_all(
                &saved.apps,
                &saved.outputs,
                saved.master_equalizer,
                &saved.presets,
            )
            .unwrap();
        assert_eq!(store.load_all().unwrap(), saved);
        let written = fs::read_to_string(dir.path().join("volumes.json")).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&written).unwrap(),
            serde_json::from_str::<serde_json::Value>(FIXTURE).unwrap(),
            "every field of the file is read and written back"
        );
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
            .save_all(
                &settings(&[("a", 50, false)]),
                &outputs,
                EqSetting::default(),
                &Presets::default(),
            )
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

    #[test]
    fn equalizer_presets_round_trip_by_id_and_following_is_not_written() {
        let dir = TempDir::new("vol-eq");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let all: BTreeMap<String, Setting> = EqPreset::ALL
            .into_iter()
            .map(|preset| {
                let setting = Setting::new(100, false).with_equalizer(preset);
                (preset.id().to_string(), setting)
            })
            .collect();
        store.save(&all).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(
            loaded.len(),
            EqPreset::ALL.len(),
            "an own flat is remembered"
        );
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
        for preset in &EqPreset::ALL {
            assert_eq!(loaded[preset.id()].equalizer, Some((*preset).into()));
            assert_eq!(json["apps"][preset.id()]["equalizer"], preset.id());
        }
        let both = Setting::new(40, true)
            .with_balance(-50)
            .with_equalizer(EqPreset::BassBoost);
        store.save(&[("x".to_string(), both)].into()).unwrap();
        assert_eq!(store.load().unwrap()["x"], both, "volume and balance stay");
        let mut flat = BTreeMap::new();
        flat.insert("y".to_string(), Setting::new(50, false).with_balance(30));
        store.save(&flat).unwrap();
        let text = fs::read_to_string(store.path()).unwrap();
        assert!(
            !text.contains("equalizer"),
            "no key while it follows: {text}"
        );
    }

    #[test]
    fn missing_or_bad_stored_presets_follow_the_master() {
        let dir = TempDir::new("vol-eq-bad");
        let store = VolumeStore::new(dir.path().to_path_buf());
        fs::write(
            store.path(),
            r#"{"version":1,"apps":{
                "none":{"volume":50,"muted":false},
                "unknown":{"volume":50,"muted":false,"equalizer":"disco"},
                "case":{"volume":50,"muted":false,"equalizer":"Rock"},
                "number":{"volume":50,"muted":false,"equalizer":3},
                "null":{"volume":50,"muted":false,"equalizer":null},
                "object":{"volume":50,"muted":false,"equalizer":{"id":"rock"}},
                "default":{"volume":50,"muted":false,"equalizer":"default"},
                "flat":{"volume":50,"muted":false,"equalizer":"flat"},
                "good":{"volume":50,"muted":false,"balance":-30,"equalizer":"treble_boost"}
            }}"#,
        )
        .unwrap();
        let loaded = store.load().unwrap();
        for app in [
            "none", "unknown", "case", "number", "null", "object", "default",
        ] {
            assert_eq!(loaded[app], Setting::new(50, false), "{app}");
            assert_eq!(loaded[app].equalizer, None, "{app} follows");
        }
        assert_eq!(
            loaded["flat"],
            Setting::new(50, false).with_equalizer(EqPreset::Flat),
            "an own flat"
        );
        assert_eq!(
            loaded["good"],
            Setting::new(50, false)
                .with_balance(-30)
                .with_equalizer(EqPreset::TrebleBoost)
        );
    }

    #[test]
    fn custom_curves_round_trip_with_or_without_a_preset_playing() {
        use crate::service::EqChoice;
        let dir = TempDir::new("vol-eq-custom");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let curve = [-12, -11, -1, 0, 1, 5, 11, 12, 0, -3];
        let custom = Setting::default().with_equalizer_curve(curve);
        let cases = [
            ("preset", Setting::default().with_equalizer(EqPreset::Pop)),
            ("custom", custom),
            ("kept", custom.with_equalizer(EqPreset::Rock)),
            ("kept_under_flat", custom.with_equalizer(EqPreset::Flat)),
            ("kept_following", custom.following()),
            (
                "custom_zeros",
                Setting::default().with_equalizer_curve([0; 10]),
            ),
        ];
        store
            .save(&cases.map(|(app, s)| (app.to_string(), s)).into())
            .unwrap();
        let loaded = store.load().unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
        for (app, setting) in cases {
            assert_eq!(loaded[app], setting, "{app}");
        }
        let entry = |app: &str| json["apps"][app].clone();
        assert_eq!(entry("preset")["equalizer"], "pop");
        assert!(entry("preset").get("equalizer_custom").is_none());
        assert_eq!(entry("custom")["equalizer"], "custom");
        assert_eq!(
            entry("custom")["equalizer_custom"],
            serde_json::json!(curve)
        );
        assert_eq!(entry("kept")["equalizer"], "rock");
        assert_eq!(entry("kept")["equalizer_custom"], serde_json::json!(curve));
        assert_eq!(entry("kept_under_flat")["equalizer"], "flat");
        assert!(entry("kept_following").get("equalizer").is_none());
        for app in ["kept_under_flat", "kept_following"] {
            assert_eq!(
                entry(app)["equalizer_custom"],
                serde_json::json!(curve),
                "{app}: a kept curve is remembered even while it does not play"
            );
        }
        assert_eq!(entry("custom_zeros")["equalizer"], "custom");
        assert!(entry("custom_zeros").get("equalizer_custom").is_none());
        assert_eq!(loaded["custom_zeros"].equalizer, Some(EqChoice::Custom));
        assert_eq!(loaded["custom_zeros"].equalizer_custom, [0; 10]);
    }

    #[test]
    fn stored_custom_curves_are_read_leniently() {
        use crate::service::EqChoice;
        let dir = TempDir::new("vol-eq-curve-bad");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let entry = |curve: &str| {
            format!(
                r#"{{"volume":50,"muted":false,"equalizer":"custom","equalizer_custom":{curve}}}"#
            )
        };
        let cases = [
            (
                "edges",
                "[-12,12,0,0,0,0,0,0,0,-12]",
                [-12, 12, 0, 0, 0, 0, 0, 0, 0, -12],
            ),
            (
                "beyond",
                "[-13,13,-1000,1e30,0,0,0,0,0,99]",
                [-12, 12, -12, 12, 0, 0, 0, 0, 0, 12],
            ),
            (
                "floats",
                "[1.4,1.5,-1.5,-0.4,2.6,0,0,0,0,11.9]",
                [1, 2, -2, 0, 3, 0, 0, 0, 0, 12],
            ),
            ("nine", "[1,1,1,1,1,1,1,1,1]", [0; 10]),
            ("eleven", "[1,1,1,1,1,1,1,1,1,1,1]", [0; 10]),
            ("string_in", r#"[1,1,1,"1",1,1,1,1,1,1]"#, [0; 10]),
            ("null_in", "[1,1,1,null,1,1,1,1,1,1]", [0; 10]),
            ("null", "null", [0; 10]),
            ("string", r#""1,2,3""#, [0; 10]),
            ("object", r#"{"0":1}"#, [0; 10]),
            ("empty", "[]", [0; 10]),
        ];
        let apps: Vec<String> = cases
            .iter()
            .map(|(app, curve, _)| format!(r#""{app}":{}"#, entry(curve)))
            .chain([r#""old":{"volume":50,"muted":false,"balance":20}"#.to_string()])
            .collect();
        fs::write(
            store.path(),
            format!(r#"{{"version":1,"apps":{{{}}}}}"#, apps.join(",")),
        )
        .unwrap();
        let loaded = store.load().unwrap();
        for (app, _, curve) in cases {
            assert_eq!(loaded[app].equalizer, Some(EqChoice::Custom), "{app}");
            assert_eq!(loaded[app].equalizer_custom, curve, "{app}");
        }
        assert_eq!(
            loaded["old"],
            Setting::new(50, false).with_balance(20),
            "an older file without the keys"
        );
        assert_eq!(loaded["old"].equalizer, None, "follows");
        assert_eq!(loaded["old"].equalizer_custom, [0; 10]);
    }

    #[test]
    fn points_round_trip_for_apps_and_the_master_and_none_writes_no_key() {
        use crate::service::points::tests::points;
        let dir = TempDir::new("vol-eq-points");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let ten: Vec<(f32, f32)> = (1..=10).map(|n| (n as f32 * 100.0, 1.5)).collect();
        for values in [&[][..], &[(2500.0, -4.5)], &ten] {
            let points = points(values);
            let app = Setting::default()
                .with_equalizer_curve([1; BANDS])
                .with_equalizer_points(points);
            let kept = app.with_equalizer(EqPreset::Rock);
            let master = EqSetting::default().with_points(points);
            let apps = [("a".to_string(), app), ("kept".to_string(), kept)].into();
            store
                .save_all(&apps, &BTreeMap::new(), master, &Presets::default())
                .unwrap();
            let saved = store.load_all().unwrap();
            assert_eq!((saved.apps, saved.master_equalizer), (apps, master));
            let json: serde_json::Value =
                serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
            assert_eq!(json["apps"]["a"]["equalizer"], "points");
            assert_eq!(json["master_equalizer"], "points");
            for list in [
                &json["apps"]["a"]["equalizer_points"],
                &json["apps"]["kept"]["equalizer_points"],
                &json["master_equalizer_points"],
            ] {
                let written = list.as_array().map(Vec::len);
                assert_eq!(written, Some(values.len()).filter(|&len| len > 0));
            }
        }
    }

    #[test]
    fn stored_points_are_read_leniently() {
        use crate::service::EqChoice;
        use crate::service::points::tests::points;
        let dir = TempDir::new("vol-eq-points-bad");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let good = r#"{"hz":100,"db":3,"q":1,"kind":"peak"}"#;
        let eleven = [good; 11].join(",");
        let hundred = (100.0, 3.0);
        let mut second = points(&[hundred, hundred]);
        second.0[0] = None;
        let cases = [
            ("[]".to_string(), points(&[])),
            (format!("[{eleven}]"), points(&[hundred; 10])),
            (
                format!(r#"[{{"hz":90,"db":1,"q":1,"kind":"notch"}},{good}]"#),
                second,
            ),
            (format!("[null,{good}]"), second),
            (format!(r#"[{{"hz":"90","db":1}},{good}]"#), second),
            (format!("[7,{good}]"), second),
            (
                r#"[{"hz":19,"db":12.5},{"hz":20001,"db":-13,"q":1,"new":true}]"#.to_string(),
                points(&[(20.0, 12.0), (20_000.0, -12.0)]),
            ),
            ("null".to_string(), points(&[])),
            (r#""100:3""#.to_string(), points(&[])),
            (r#"{"0":1}"#.to_string(), points(&[])),
        ];
        for (list, read) in cases {
            fs::write(
                store.path(),
                format!(
                    r#"{{"version":1,"apps":{{"a":{{"volume":50,"muted":false,"equalizer":"points","equalizer_points":{list}}}}},"master_equalizer":"points","master_equalizer_points":{list}}}"#
                ),
            )
            .unwrap();
            let saved = store.load_all().unwrap();
            assert_eq!(saved.apps["a"].equalizer_points, read, "{list}");
            assert_eq!(saved.apps["a"].equalizer, Some(EqChoice::Points));
            assert_eq!(
                saved.master_equalizer,
                EqSetting::default().with_points(read),
                "{list}"
            );
        }
        fs::write(
            store.path(),
            r#"{"version":1,"apps":{"a":{"volume":50,"muted":false,"equalizer":"rock"}},"master_equalizer":"pop"}"#,
        )
        .unwrap();
        let old = store.load_all().unwrap();
        assert!(old.apps["a"].equalizer_points.is_empty(), "an older file");
        assert!(old.master_equalizer.points.is_empty());
    }

    #[test]
    fn a_stored_number_however_large_is_brought_into_range_and_the_file_stays() {
        use crate::service::points::tests::points;
        let dir = TempDir::new("vol-eq-huge");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let digits = "9".repeat(400);
        // Around the largest f32 (3.4028e38) and the largest f64 (1.7977e308).
        for huge in [
            "1e30", "3.4e38", "3.5e38", "1.7e308", "1.8e308", "1e999", &digits,
        ] {
            let list = format!(
                r#"[{{"hz":{huge},"db":3}},{{"hz":-{huge},"db":-{huge}}},{{"hz":100,"db":{huge},"q":{huge}}},{{"hz":100,"db":3,"new":[[{huge}]]}}]"#
            );
            let mut read = points(&[(20_000.0, 3.0), (20.0, -12.0), (100.0, 12.0), (100.0, 3.0)]);
            let widest = EqBand {
                q: 6.0,
                ..read.0[2].unwrap().band()
            };
            read.0[2] = EqPoint::new(widest);
            let curve = format!("[{huge},-{huge},1,0,0,0,0,0,0,0]");
            let custom = [12, -12, 1, 0, 0, 0, 0, 0, 0, 0];
            fs::write(
                store.path(),
                format!(
                    r#"{{"version":1,"apps":{{
                        "a":{{"volume":50,"muted":false,"balance":-{huge},"equalizer":"points","equalizer_custom":{curve},"equalizer_points":{list}}},
                        "b":{{"volume":30,"muted":false,"equalizer":{huge}}}
                    }},"master_equalizer":"points","master_equalizer_custom":{curve},"master_equalizer_points":{list}}}"#
                ),
            )
            .unwrap();
            let saved = store.load_all().unwrap();
            let a = saved.apps["a"];
            assert_eq!(a.equalizer_points, read, "{huge}");
            assert_eq!((a.equalizer_custom, a.balance), (custom, -100), "{huge}");
            assert_eq!(saved.apps["b"], Setting::new(30, false), "{huge}");
            let master = EqSetting {
                choice: EqChoice::Points,
                custom,
                points: read,
            };
            assert_eq!(saved.master_equalizer, master, "{huge}");
            assert!(store.path().exists(), "not moved aside: {huge}");
        }
    }

    #[test]
    fn a_bad_point_beside_a_huge_number_empties_only_its_own_slot() {
        use crate::service::points::tests::points;
        let dir = TempDir::new("vol-eq-huge-bad");
        let store = VolumeStore::new(dir.path().to_path_buf());
        fs::write(
            store.path(),
            r#"{"version":1,"apps":{},"master_equalizer_points":[{"hz":"90","db":1},{"hz":1e999,"db":3},1e999]}"#,
        )
        .unwrap();
        let mut read = points(&[(100.0, 0.0), (20_000.0, 3.0)]);
        read.0[0] = None;
        assert_eq!(store.load_all().unwrap().master_equalizer.points, read);
    }

    #[test]
    fn a_point_in_the_last_slot_alone_round_trips_and_one_slot_later_is_cut() {
        use crate::service::points::tests::points;
        let dir = TempDir::new("vol-eq-last-slot");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let mut last = EqPoints::default();
        last.0[BANDS - 1] = points(&[(100.0, 3.0)]).0[0];
        let master = EqSetting::default().with_points(last);
        let app = Setting::default().with_equalizer_points(last);
        let apps = [("a".to_string(), app)].into();
        store
            .save_all(&apps, &BTreeMap::new(), master, &Presets::default())
            .unwrap();
        let saved = store.load_all().unwrap();
        assert_eq!((saved.apps, saved.master_equalizer), (apps, master));
        let text = fs::read_to_string(store.path()).unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let list = json["master_equalizer_points"].as_array_mut().unwrap();
        assert_eq!(list.len(), BANDS);
        assert!(list[..BANDS - 1].iter().all(serde_json::Value::is_null));
        list.insert(0, serde_json::Value::Null);
        fs::write(store.path(), json.to_string()).unwrap();
        assert!(store.load_all().unwrap().master_equalizer.points.is_empty());
    }

    #[test]
    fn the_master_equalizer_round_trips_at_the_top_and_is_left_out_when_flat() {
        let dir = TempDir::new("vol-master");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let curve = [3, 0, 0, 0, 0, 0, 0, 0, 0, -12];
        let custom = EqSetting::default().with_curve(curve.map(i64::from));
        let top = |master: EqSetting| {
            store
                .save_all(
                    &BTreeMap::new(),
                    &BTreeMap::new(),
                    master,
                    &Presets::default(),
                )
                .unwrap();
            assert_eq!(store.load_all().unwrap().master_equalizer, master);
            serde_json::from_slice::<serde_json::Value>(&fs::read(store.path()).unwrap()).unwrap()
        };
        let flat = top(EqSetting::default());
        assert_eq!(
            flat,
            serde_json::json!({ "version": 1, "apps": {} }),
            "flat: no keys"
        );
        let rock = top(EqSetting::default().with_choice(EqPreset::Rock));
        assert_eq!(rock["master_equalizer"], "rock");
        assert!(rock.get("master_equalizer_custom").is_none());
        let json = top(custom);
        assert_eq!(json["master_equalizer"], "custom");
        assert_eq!(json["master_equalizer_custom"], serde_json::json!(curve));
        let kept = top(custom.with_choice(EqPreset::Jazz));
        assert_eq!(kept["master_equalizer"], "jazz");
        assert_eq!(
            kept["master_equalizer_custom"],
            serde_json::json!(curve),
            "the master's curve is kept under a preset"
        );
        let kept_flat = top(custom.with_choice(EqPreset::Flat));
        assert!(kept_flat.get("master_equalizer").is_none());
        assert_eq!(
            kept_flat["master_equalizer_custom"],
            serde_json::json!(curve)
        );
    }

    #[test]
    fn a_missing_or_bad_master_equalizer_is_read_as_flat_and_the_apps_stay() {
        let dir = TempDir::new("vol-master-bad");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let app = r#""apps":{"a":{"volume":50,"muted":false}}"#;
        let cases = [
            ("", EqSetting::default()),
            (r#","master_equalizer":"disco""#, EqSetting::default()),
            (r#","master_equalizer":"default""#, EqSetting::default()),
            (r#","master_equalizer":7"#, EqSetting::default()),
            (r#","master_equalizer":null"#, EqSetting::default()),
            (
                r#","master_equalizer":"pop","master_equalizer_custom":[1,2]"#,
                EqSetting::default().with_choice(EqPreset::Pop),
            ),
            (
                r#","master_equalizer_custom":[99,-99,1.6,0,0,0,0,0,0,0]"#,
                EqSetting {
                    custom: [12, -12, 2, 0, 0, 0, 0, 0, 0, 0],
                    ..EqSetting::default()
                },
            ),
            (
                r#","master_equalizer":"custom","master_equalizer_custom":"x""#,
                EqSetting::default().with_choice(crate::service::EqChoice::Custom),
            ),
        ];
        for (keys, master) in cases {
            fs::write(store.path(), format!(r#"{{"version":1,{app}{keys}}}"#)).unwrap();
            let saved = store.load_all().unwrap();
            assert_eq!(saved.master_equalizer, master, "{keys}");
            assert_eq!(saved.apps, settings(&[("a", 50, false)]), "{keys}");
        }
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

    const FIXTURE: &str = r#"{
  "version": 1,
  "apps": {
    "com.example.a": {
      "volume": 20,
      "muted": false
    },
    "com.example.b": {
      "volume": 150,
      "muted": true,
      "balance": -30
    }
  },
  "outputs": {
    "com.example.a": {
      "uid": "device-1",
      "name": "Desk speakers"
    }
  }
}"#;

    fn fixture() -> (BTreeMap<String, Setting>, BTreeMap<String, Route>) {
        let mut apps = settings(&[
            ("com.example.a", 20, false),
            ("com.example.idle", 100, false),
        ]);
        apps.insert(
            "com.example.b".into(),
            Setting::new(150, true).with_balance(-30),
        );
        let outputs = [(
            "com.example.a".to_string(),
            Route {
                uid: "device-1".into(),
                name: "Desk speakers".into(),
            },
        )]
        .into();
        (apps, outputs)
    }

    #[test]
    fn the_file_is_written_byte_for_byte_as_before_and_is_the_owners_only() {
        let dir = TempDir::new("vol-fixture");
        let store = VolumeStore::new(dir.path().join("audio"));
        let (apps, outputs) = fixture();
        store
            .save_all(&apps, &outputs, EqSetting::default(), &Presets::default())
            .unwrap();
        assert_eq!(fs::read_to_string(store.path()).unwrap(), FIXTURE);
        assert_mode(&store.path(), 0o600);
        assert_mode(&dir.path().join("audio"), 0o700);
        store.save(&BTreeMap::new()).unwrap();
        assert_eq!(
            fs::read_to_string(store.path()).unwrap(),
            "{\n  \"version\": 1,\n  \"apps\": {}\n}"
        );
        fs::write(store.path(), FIXTURE).unwrap();
        let saved = store.load_all().unwrap();
        let mut stored = apps.clone();
        stored.remove("com.example.idle");
        assert_eq!((saved.apps, saved.outputs), (stored, outputs));
    }

    #[test]
    fn a_newer_file_next_to_a_broken_copy_goes_to_the_next_number_with_the_whole_message() {
        let dir = TempDir::new("vol-fixture-newer");
        let store = VolumeStore::new(dir.path().to_path_buf());
        fs::write(dir.path().join("volumes.json.broken"), b"older").unwrap();
        let newer = FIXTURE.replace("\"version\": 1", "\"version\": 2");
        fs::write(store.path(), &newer).unwrap();
        let path = store.path().display().to_string();
        assert_eq!(
            format!("{:#}", store.load_all().unwrap_err()),
            format!("moved to {path}.broken.1: broken {path}: unknown volumes file version 2")
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("volumes.json.broken.1")).unwrap(),
            newer
        );
        fs::write(store.path(), b"").unwrap();
        assert_eq!(
            format!("{:#}", store.load().unwrap_err()),
            format!(
                "moved to {path}.broken.2: broken {path}: not a volumes file: EOF while parsing \
                 a value at line 1 column 0"
            )
        );
        fs::write(store.path(), br#"{"version":1}"#).unwrap();
        assert_eq!(
            format!("{:#}", store.load().unwrap_err()),
            format!(
                "moved to {path}.broken.3: broken {path}: invalid volumes: missing field `apps` \
                 at line 1 column 13"
            )
        );
        assert_eq!(store.load_all().unwrap(), Saved::default());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_moved_aside_says_so_and_stays() {
        let dir = TempDir::new("vol-fixture-stuck");
        let store = VolumeStore::new(dir.path().to_path_buf());
        fs::write(store.path(), b"x").unwrap();
        let path = store.path().display().to_string();
        let loaded = with_read_only(dir.path(), || store.load().map_err(|e| format!("{e:#}")));
        let error = loaded.unwrap_err();
        assert!(
            error.starts_with(&format!(
                "cannot move it aside: Permission denied (os error 13): broken {path}: not a \
                 volumes file: "
            )),
            "{error}"
        );
        assert_eq!(fs::read(store.path()).unwrap(), b"x");
    }

    /// Runs `body` with `dir` read-only, so nothing in it can be renamed.
    #[cfg(unix)]
    fn with_read_only<T>(dir: &std::path::Path, body: impl FnOnce() -> T) -> T {
        set_mode(dir, 0o500);
        let result = body();
        set_mode(dir, 0o700);
        result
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

    #[test]
    fn saved_presets_and_who_plays_them_round_trip() {
        use crate::service::presets::tests::{desk, night_and_desk};
        let dir = TempDir::new("vol-saved-presets");
        let store = VolumeStore::new(dir.path().to_path_buf());
        let presets = night_and_desk();
        let [night, desk_preset] = [1, 2].map(|id| presets.get(id).unwrap().saved());
        assert_eq!(desk_preset.curve, desk());
        let own = Setting::default().with_equalizer_curve([2; BANDS]);
        let apps: BTreeMap<_, _> = [
            ("a".to_string(), own.with_equalizer(night)),
            (
                "b".to_string(),
                Setting::default().with_equalizer(desk_preset),
            ),
        ]
        .into();
        for master in [night, desk_preset] {
            let master = EqSetting::default()
                .with_curve([5; BANDS])
                .with_choice(master);
            store
                .save_all(&apps, &BTreeMap::new(), master, &presets)
                .unwrap();
            let json: serde_json::Value =
                serde_json::from_slice(&fs::read(store.path()).unwrap()).unwrap();
            assert_eq!(json["version"], 1);
            assert_eq!(json["apps"]["a"]["equalizer"], "saved:1");
            assert_eq!(json["apps"]["b"]["equalizer"], "saved:2");
            assert_eq!(json["equalizer_presets"][0]["name"], "Night");
            let wanted = Saved {
                apps: apps.clone(),
                outputs: BTreeMap::new(),
                master_equalizer: master,
                presets: presets.clone(),
            };
            assert_eq!(store.load_all().unwrap(), wanted);
            assert_eq!(store.peek_master(), Some(master), "with the preset's curve");
        }
    }

    #[test]
    fn a_file_without_presets_is_written_back_byte_for_byte() {
        let bands = |db: i8| vec![format!("      {db}"); BANDS].join(",\n");
        let old = format!(
            r#"{{
  "version": 1,
  "apps": {{
    "a": {{
      "volume": 100,
      "muted": false,
      "equalizer": "rock"
    }},
    "b": {{
      "volume": 40,
      "muted": true,
      "balance": 25,
      "equalizer": "custom",
      "equalizer_custom": [
{}
      ]
    }}
  }},
  "master_equalizer": "custom",
  "master_equalizer_custom": [
{}
  ]
}}"#,
            bands(-3).replace("      ", "        "),
            bands(5).replace("      ", "    "),
        );
        let dir = TempDir::new("vol-no-presets");
        let store = VolumeStore::new(dir.path().to_path_buf());
        for text in [old.as_str(), FIXTURE] {
            fs::write(store.path(), text).unwrap();
            let saved = store.load_all().unwrap();
            assert!(saved.presets.is_empty());
            store
                .save_all(
                    &saved.apps,
                    &saved.outputs,
                    saved.master_equalizer,
                    &saved.presets,
                )
                .unwrap();
            assert_eq!(fs::read_to_string(store.path()).unwrap(), text);
        }
    }

    #[test]
    fn a_preset_the_file_does_not_have_follows_the_master_and_the_master_is_flat() {
        let dir = TempDir::new("vol-unknown-preset");
        let store = VolumeStore::new(dir.path().to_path_buf());
        // Id 2 is a repeated name and id 5 a bad entry: both are left out.
        let presets = r#"[{"id":1,"name":"Night","bands":[1,1,1,1,1,1,1,1,1,1]},
            {"id":2,"name":"night","points":[]},{"id":5,"name":"Bad"}]"#;
        for unknown in [
            "saved:2", "saved:3", "saved:5", "saved:", "saved:x", "saved", "saved:-1",
        ] {
            let text = format!(
                r#"{{"version":1,"equalizer_presets":{presets},"apps":{{
                    "lost":{{"volume":50,"muted":false,"equalizer":"{unknown}",
                        "equalizer_custom":[2,2,2,2,2,2,2,2,2,2]}},
                    "user":{{"volume":50,"muted":false,"equalizer":"saved:1"}}}},
                    "master_equalizer":"{unknown}","master_equalizer_custom":[3,3,3,3,3,3,3,3,3,3]}}"#
            );
            fs::write(store.path(), text).unwrap();
            let saved = store.load_all().unwrap();
            assert_eq!(saved.presets.list().len(), 1);
            assert_eq!(saved.apps["lost"].equalizer, None, "{unknown}");
            assert_eq!(saved.apps["lost"].equalizer_custom, [2; BANDS]);
            assert_eq!(saved.apps["user"].equalizer_bands(), [1; BANDS]);
            let flat = EqSetting::default().with_curve([3; BANDS]);
            let flat = flat.with_choice(EqPreset::Flat);
            assert_eq!(saved.master_equalizer, flat, "{unknown}");
            assert_eq!(store.peek_master(), Some(flat));
        }
    }
}
