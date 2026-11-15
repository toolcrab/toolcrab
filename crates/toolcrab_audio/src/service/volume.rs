//! Volume settings, which apps may be controlled, and the plan of which taps to create,
//! rebuild or remove. Pure logic, no Core Audio.

use std::collections::BTreeMap;

use toolcrab_platform::TapError;

use serde::{Deserialize, Serialize};

use super::apps::AppRow;

/// Highest volume in percent (200 = twice as loud).
pub const MAX_VOLUME: u16 = 200;

/// One app's volume as the user set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    /// Percent, 0–200; 100 is the app's own volume.
    pub volume: u16,
    pub muted: bool,
}

impl Default for Setting {
    fn default() -> Self {
        Self {
            volume: 100,
            muted: false,
        }
    }
}

impl Setting {
    /// A setting with the volume clamped to 0–200.
    pub fn new(volume: i64, muted: bool) -> Self {
        Self {
            volume: volume.clamp(0, i64::from(MAX_VOLUME)) as u16,
            muted,
        }
    }

    /// True at 100 % and not muted: the app needs no tap.
    pub fn is_default(&self) -> bool {
        *self == Setting::default()
    }

    /// The factor samples are multiplied with: (v/100)² up to 100 % (so the slider feels even
    /// to the ear), then linear up to 2.0 at 200 %; 0 when muted.
    pub fn gain(&self) -> f32 {
        if self.muted {
            return 0.0;
        }
        let volume = f32::from(self.volume.min(MAX_VOLUME));
        if volume <= 100.0 {
            (volume / 100.0).powi(2)
        } else {
            1.0 + (volume - 100.0) / 100.0
        }
    }
}

const CALL_REASON: &str = "it is a call app; changing its audio can break calls";
const PRO_AUDIO_REASON: &str = "it is a music production app that manages its own audio";

/// Bundle id prefixes that are never tapped, with the reason: call apps (a tap can break echo
/// cancellation and calls) and music production apps (they manage their own audio routing).
pub const NEVER_CONTROLLED: &[(&str, &str)] = &[
    ("us.zoom.xos", CALL_REASON),
    ("com.microsoft.teams", CALL_REASON),
    ("com.hnc.Discord", CALL_REASON),
    ("com.apple.FaceTime", CALL_REASON),
    ("com.skype.skype", CALL_REASON),
    ("com.cisco.webexmeetingsapp", CALL_REASON),
    ("Cisco-Systems.Spark", CALL_REASON),
    ("com.apple.logic10", PRO_AUDIO_REASON),
    ("com.apple.mainstage", PRO_AUDIO_REASON),
    ("com.apple.garageband", PRO_AUDIO_REASON),
    ("com.ableton.live", PRO_AUDIO_REASON),
    ("com.bitwig.BitwigStudio", PRO_AUDIO_REASON),
    ("com.image-line.flstudio", PRO_AUDIO_REASON),
    ("com.avid.ProTools", PRO_AUDIO_REASON),
    ("com.cockos.reaper", PRO_AUDIO_REASON),
    ("com.presonus.studioone", PRO_AUDIO_REASON),
    ("com.steinberg.cubase", PRO_AUDIO_REASON),
];

/// Why an app cannot be controlled, or `None` when it can.
pub fn not_controllable_reason(row: &AppRow) -> Option<String> {
    let Some(bundle_id) = &row.bundle_id else {
        return Some("it has no bundle id, so its volume could not be remembered".into());
    };
    if bundle_id.starts_with("org.toolcrab.Toolcrab") {
        return Some("it is Toolcrab itself".into());
    }
    if let Some((_, reason)) = NEVER_CONTROLLED
        .iter()
        .find(|(prefix, _)| bundle_id.starts_with(prefix))
    {
        return Some((*reason).into());
    }
    None
}

/// True for failures that can go away by themselves (the app's processes come back, an output
/// device appears), which are retried with a backoff. A refusal (usually a missing permission)
/// is not: it waits for the user's next change.
pub fn can_heal(error: &TapError) -> bool {
    matches!(error, TapError::ProcessesGone | TapError::NoOutputDevice)
}

/// The row an `app` argument means: a bundle id or an exact app name, both case-insensitive.
/// Only regular apps (with an owner) are matched by name; daemons only by bundle id.
pub fn resolve<'a>(rows: &'a [AppRow], app: &str) -> Result<&'a AppRow, String> {
    let wanted = app.trim();
    let by_bundle: Vec<&AppRow> = rows
        .iter()
        .filter(|row| {
            row.bundle_id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(wanted))
        })
        .collect();
    let matches = if by_bundle.is_empty() {
        rows.iter()
            .filter(|row| row.has_owner && row.name.to_lowercase() == wanted.to_lowercase())
            .collect()
    } else {
        by_bundle
    };
    match matches.as_slice() {
        [row] => Ok(row),
        [] => {
            let names: Vec<&str> = rows
                .iter()
                .filter(|row| row.has_owner)
                .map(|row| row.name.as_str())
                .collect();
            Err(format!(
                "no app `{wanted}` uses audio now; apps: {}",
                if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                }
            ))
        }
        several => {
            let options: Vec<String> = several
                .iter()
                .map(|row| {
                    format!(
                        "{} ({})",
                        row.name,
                        row.bundle_id.as_deref().unwrap_or("no bundle id")
                    )
                })
                .collect();
            Err(format!(
                "`{wanted}` matches several apps: {}; use the bundle id",
                options.join(", ")
            ))
        }
    }
}

/// What a tap is for: these processes, towards this output device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapTarget {
    pub pids: Vec<i32>,
    pub output: String,
}

/// One step to bring the taps in line with the settings.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Create {
        app: String,
        target: TapTarget,
        gain: f32,
    },
    /// Remove the tap, then create it again for the new target.
    Rebuild {
        app: String,
        target: TapTarget,
        gain: f32,
    },
    Destroy {
        app: String,
    },
    Gain {
        app: String,
        gain: f32,
    },
}

/// The steps from the current taps to the wanted ones. `apps` maps a bundle id to the pids of
/// that controllable app now; `failed` holds the targets whose tap could not start, which are
/// not retried until their target changes (no retry loop).
pub fn plan(
    apps: &BTreeMap<String, Vec<i32>>,
    settings: &BTreeMap<String, Setting>,
    taps: &BTreeMap<String, TapTarget>,
    failed: &BTreeMap<String, TapTarget>,
    output: Option<&str>,
) -> Vec<Action> {
    let target_of = |app: &str| -> Option<TapTarget> {
        let pids = apps.get(app).filter(|pids| !pids.is_empty())?;
        Some(TapTarget {
            pids: pids.clone(),
            output: output?.to_string(),
        })
    };
    let wanted = |app: &str| settings.get(app).filter(|setting| !setting.is_default());

    let mut actions = Vec::new();
    for (app, current) in taps {
        match (wanted(app), target_of(app)) {
            (Some(setting), Some(target)) if target == *current => {
                actions.push(Action::Gain {
                    app: app.clone(),
                    gain: setting.gain(),
                });
            }
            (Some(setting), Some(target)) => {
                actions.push(Action::Rebuild {
                    app: app.clone(),
                    target,
                    gain: setting.gain(),
                });
            }
            _ => actions.push(Action::Destroy { app: app.clone() }),
        }
    }
    for (app, setting) in settings {
        if setting.is_default() || taps.contains_key(app) {
            continue;
        }
        if let Some(target) = target_of(app)
            && failed.get(app) != Some(&target)
        {
            actions.push(Action::Create {
                app: app.clone(),
                target,
                gain: setting.gain(),
            });
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, bundle: Option<&str>, has_owner: bool) -> AppRow {
        AppRow {
            name: name.into(),
            bundle_id: bundle.map(str::to_string),
            pid: 1,
            playing: false,
            pids: vec![1],
            has_owner,
        }
    }

    #[test]
    fn gain_curve_at_the_boundaries_and_in_between() {
        for (volume, gain) in [
            (0, 0.0),
            (1, 0.0001),
            (20, 0.04),
            (50, 0.25),
            (99, 0.9801),
            (100, 1.0),
            (101, 1.01),
            (150, 1.5),
            (199, 1.99),
            (200, 2.0),
        ] {
            let got = Setting::new(volume, false).gain();
            assert!((got - gain).abs() < 1e-6, "{volume}%: {got} != {gain}");
        }
    }

    #[test]
    fn volume_is_clamped_to_0_and_200() {
        assert_eq!(Setting::new(-5, false).volume, 0);
        assert_eq!(Setting::new(201, false).volume, 200);
        assert_eq!(Setting::new(i64::MAX, false).volume, 200);
        assert_eq!(Setting::new(i64::MIN, false).volume, 0);
    }

    #[test]
    fn mute_gives_zero_gain_and_keeps_the_volume() {
        let muted = Setting::new(150, true);
        assert_eq!(muted.gain(), 0.0);
        assert_eq!(muted.volume, 150);
        assert_eq!(
            Setting {
                muted: false,
                ..muted
            }
            .gain(),
            1.5
        );
    }

    #[test]
    fn only_100_percent_unmuted_is_default() {
        assert!(Setting::new(100, false).is_default());
        assert!(!Setting::new(99, false).is_default());
        assert!(!Setting::new(101, false).is_default());
        assert!(!Setting::new(100, true).is_default());
    }

    #[test]
    fn only_gone_processes_and_a_missing_device_can_heal() {
        assert!(can_heal(&TapError::ProcessesGone));
        assert!(can_heal(&TapError::NoOutputDevice));
        assert!(!can_heal(&TapError::Refused {
            step: "create the tap",
            status: 1
        }));
    }

    #[test]
    fn deny_list_names_the_reason_and_lets_others_pass() {
        let reason = |bundle: Option<&str>| not_controllable_reason(&row("x", bundle, true));
        assert_eq!(reason(Some("com.google.Chrome")), None);
        assert_eq!(reason(Some("com.apple.Music")), None);
        assert!(reason(Some("us.zoom.xos")).unwrap().contains("call app"));
        assert!(
            reason(Some("com.microsoft.teams2"))
                .unwrap()
                .contains("call app"),
            "prefix match"
        );
        assert!(
            reason(Some("com.apple.FaceTime"))
                .unwrap()
                .contains("call app")
        );
        assert!(
            reason(Some("com.apple.logic10"))
                .unwrap()
                .contains("music production")
        );
        assert!(
            reason(Some("com.ableton.live.12"))
                .unwrap()
                .contains("music production")
        );
        assert!(
            reason(Some("org.toolcrab.Toolcrab.dev"))
                .unwrap()
                .contains("Toolcrab")
        );
        assert!(reason(None).unwrap().contains("no bundle id"));
        assert_eq!(
            reason(Some("com.apple.Musical")),
            None,
            "near miss of no listed prefix"
        );
        assert_eq!(reason(Some("us.zoom")), None, "shorter than the listed id");
    }

    fn rows() -> Vec<AppRow> {
        vec![
            row("Google Chrome", Some("com.google.Chrome"), true),
            row("Player", Some("com.one.Player"), true),
            row("Player", Some("com.two.Player"), true),
            row("Музыка", Some("ru.example.Muzyka"), true),
            row("heard", None, false),
            row("coreaudiod", Some("com.apple.coreaudiod"), false),
        ]
    }

    #[test]
    fn resolve_by_bundle_id_or_name_case_insensitive() {
        let rows = rows();
        assert_eq!(
            resolve(&rows, "com.google.chrome").unwrap().name,
            "Google Chrome"
        );
        assert_eq!(
            resolve(&rows, "google chrome").unwrap().name,
            "Google Chrome"
        );
        assert_eq!(
            resolve(&rows, "  Google Chrome ").unwrap().name,
            "Google Chrome"
        );
        assert_eq!(resolve(&rows, "МУЗЫКА").unwrap().name, "Музыка");
        assert_eq!(
            resolve(&rows, "com.two.Player")
                .unwrap()
                .bundle_id
                .as_deref(),
            Some("com.two.Player")
        );
    }

    #[test]
    fn resolve_rejects_partial_names() {
        let error = resolve(&rows(), "Chrome").unwrap_err();
        assert_eq!(
            error,
            "no app `Chrome` uses audio now; apps: Google Chrome, Player, Player, Музыка"
        );
    }

    #[test]
    fn resolve_ambiguous_name_lists_the_candidates() {
        assert_eq!(
            resolve(&rows(), "player").unwrap_err(),
            "`player` matches several apps: Player (com.one.Player), Player (com.two.Player); use the bundle id"
        );
    }

    #[test]
    fn daemons_match_by_bundle_id_but_not_by_name() {
        let rows = rows();
        assert_eq!(
            resolve(&rows, "com.apple.coreaudiod").unwrap().name,
            "coreaudiod"
        );
        assert!(resolve(&rows, "heard").is_err());
        assert!(resolve(&rows, "coreaudiod").is_err());
    }

    #[test]
    fn resolve_with_no_apps() {
        assert_eq!(
            resolve(&[], "x").unwrap_err(),
            "no app `x` uses audio now; apps: none"
        );
    }

    fn map<V: Clone>(pairs: &[(&str, V)]) -> BTreeMap<String, V> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn target(pids: &[i32], output: &str) -> TapTarget {
        TapTarget {
            pids: pids.to_vec(),
            output: output.into(),
        }
    }

    #[test]
    fn default_settings_create_nothing() {
        let apps = map(&[("a", vec![1])]);
        let settings = map(&[("a", Setting::default())]);
        assert_eq!(
            plan(
                &apps,
                &settings,
                &BTreeMap::new(),
                &BTreeMap::new(),
                Some("out")
            ),
            []
        );
        assert_eq!(
            plan(
                &apps,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeMap::new(),
                Some("out")
            ),
            []
        );
    }

    #[test]
    fn non_default_setting_of_a_present_app_creates_a_tap() {
        let apps = map(&[("a", vec![1, 2]), ("b", vec![3])]);
        let settings = map(&[("a", Setting::new(20, false))]);
        assert_eq!(
            plan(
                &apps,
                &settings,
                &BTreeMap::new(),
                &BTreeMap::new(),
                Some("out")
            ),
            [Action::Create {
                app: "a".into(),
                target: target(&[1, 2], "out"),
                gain: Setting::new(20, false).gain()
            }]
        );
    }

    #[test]
    fn setting_for_an_absent_app_waits_until_it_appears() {
        let settings = map(&[("a", Setting::new(20, false))]);
        assert_eq!(
            plan(
                &BTreeMap::new(),
                &settings,
                &BTreeMap::new(),
                &BTreeMap::new(),
                Some("out")
            ),
            []
        );
        let gone = map(&[("a", Vec::<i32>::new())]);
        assert_eq!(
            plan(
                &gone,
                &settings,
                &BTreeMap::new(),
                &BTreeMap::new(),
                Some("out")
            ),
            []
        );
    }

    #[test]
    fn no_output_device_creates_nothing_and_removes_taps() {
        let apps = map(&[("a", vec![1])]);
        let settings = map(&[
            ("a", Setting::new(20, false)),
            ("b", Setting::new(30, false)),
        ]);
        let taps = map(&[("a", target(&[1], "out"))]);
        assert_eq!(
            plan(&apps, &settings, &taps, &BTreeMap::new(), None),
            [Action::Destroy { app: "a".into() }]
        );
    }

    #[test]
    fn unchanged_tap_only_gets_its_gain() {
        let apps = map(&[("a", vec![1])]);
        let settings = map(&[("a", Setting::new(150, false))]);
        let taps = map(&[("a", target(&[1], "out"))]);
        assert_eq!(
            plan(&apps, &settings, &taps, &BTreeMap::new(), Some("out")),
            [Action::Gain {
                app: "a".into(),
                gain: 1.5
            }]
        );
    }

    #[test]
    fn helper_appearing_or_dying_rebuilds_the_tap() {
        let settings = map(&[("a", Setting::new(50, false))]);
        let taps = map(&[("a", target(&[1], "out"))]);
        for pids in [vec![1, 2], vec![2]] {
            let apps = map(&[("a", pids.clone())]);
            assert_eq!(
                plan(&apps, &settings, &taps, &BTreeMap::new(), Some("out")),
                [Action::Rebuild {
                    app: "a".into(),
                    target: target(&pids, "out"),
                    gain: 0.25
                }],
                "{pids:?}"
            );
        }
    }

    #[test]
    fn output_change_rebuilds_every_tap() {
        let apps = map(&[("a", vec![1]), ("b", vec![2])]);
        let settings = map(&[
            ("a", Setting::new(50, false)),
            ("b", Setting::new(150, true)),
        ]);
        let taps = map(&[
            ("a", target(&[1], "speakers")),
            ("b", target(&[2], "speakers")),
        ]);
        assert_eq!(
            plan(
                &apps,
                &settings,
                &taps,
                &BTreeMap::new(),
                Some("headphones")
            ),
            [
                Action::Rebuild {
                    app: "a".into(),
                    target: target(&[1], "headphones"),
                    gain: 0.25
                },
                Action::Rebuild {
                    app: "b".into(),
                    target: target(&[2], "headphones"),
                    gain: 0.0
                },
            ]
        );
    }

    #[test]
    fn app_quit_or_reset_destroys_the_tap() {
        let taps = map(&[("a", target(&[1], "out"))]);
        let wanted = map(&[("a", Setting::new(50, false))]);
        assert_eq!(
            plan(
                &BTreeMap::new(),
                &wanted,
                &taps,
                &BTreeMap::new(),
                Some("out")
            ),
            [Action::Destroy { app: "a".into() }],
            "quit"
        );
        let apps = map(&[("a", vec![1])]);
        let reset = map(&[("a", Setting::default())]);
        assert_eq!(
            plan(&apps, &reset, &taps, &BTreeMap::new(), Some("out")),
            [Action::Destroy { app: "a".into() }],
            "reset"
        );
        assert_eq!(
            plan(
                &apps,
                &BTreeMap::new(),
                &taps,
                &BTreeMap::new(),
                Some("out")
            ),
            [Action::Destroy { app: "a".into() }],
            "setting removed"
        );
    }

    #[test]
    fn a_failed_target_is_not_retried_until_it_changes() {
        let apps = map(&[("a", vec![1])]);
        let settings = map(&[("a", Setting::new(20, false))]);
        let failed = map(&[("a", target(&[1], "out"))]);
        assert_eq!(
            plan(&apps, &settings, &BTreeMap::new(), &failed, Some("out")),
            [],
            "same target"
        );
        assert_eq!(
            plan(&apps, &settings, &BTreeMap::new(), &failed, Some("other")).len(),
            1,
            "output changed"
        );
        let more = map(&[("a", vec![1, 2])]);
        assert_eq!(
            plan(&more, &settings, &BTreeMap::new(), &failed, Some("out")).len(),
            1,
            "pids changed"
        );
    }

    #[test]
    fn mixed_plan_in_bundle_id_order() {
        let apps = map(&[("a", vec![1]), ("b", vec![2]), ("c", vec![3])]);
        let settings = map(&[
            ("a", Setting::new(150, false)),
            ("c", Setting::new(0, false)),
        ]);
        let taps = map(&[("a", target(&[1], "out")), ("b", target(&[2], "out"))]);
        assert_eq!(
            plan(&apps, &settings, &taps, &BTreeMap::new(), Some("out")),
            [
                Action::Gain {
                    app: "a".into(),
                    gain: 1.5
                },
                Action::Destroy { app: "b".into() },
                Action::Create {
                    app: "c".into(),
                    target: target(&[3], "out"),
                    gain: 0.0
                },
            ]
        );
    }
}
