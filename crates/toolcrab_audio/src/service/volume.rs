//! Volume settings, which apps may be controlled, and the plan of which taps to create,
//! rebuild or remove. Pure logic, no Core Audio.

use std::collections::BTreeMap;

use toolcrab_platform::{AppId, Capabilities, Capability, Pid, TapError};

use serde::{Deserialize, Serialize};

use super::apps::AppRow;
use super::balance::{MAX_BALANCE, snap_balance};

/// Highest volume in percent (200 = twice as loud).
pub const MAX_VOLUME: u16 = 200;

/// The highest volume the mixer offers: `MAX_VOLUME` where this system boosts an app, and
/// where the boost waits for a switch only while `boost_on`; 100 elsewhere.
pub fn max_volume(capabilities: &Capabilities, boost_on: bool) -> u16 {
    let boosts = capabilities.offers(Some(Capability::AppBoost));
    let switched = capabilities.offers(Some(Capability::DelayedBoost));
    if boosts && (boost_on || !switched) {
        MAX_VOLUME
    } else {
        100
    }
}

/// One app's volume as the user set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    /// Percent, 0–200; 100 is the app's own volume.
    pub volume: u16,
    pub muted: bool,
    /// Left/right balance, -100 (full left) to 100 (full right); 0 is the centre. Absent in
    /// older files, and an unreadable value, is the centre.
    #[serde(
        default,
        skip_serializing_if = "is_centre",
        deserialize_with = "lenient_balance"
    )]
    pub balance: i32,
}

fn is_centre(balance: &i32) -> bool {
    *balance == 0
}

/// A stored balance: a number is rounded, clamped and snapped; anything else is the centre.
fn lenient_balance<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i32, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    // `as` saturates, and `snap_balance` clamps.
    Ok(value
        .as_f64()
        .map_or(0, |balance| snap_balance(balance.round() as i32)))
}

impl Default for Setting {
    fn default() -> Self {
        Self {
            volume: 100,
            muted: false,
            balance: 0,
        }
    }
}

impl Setting {
    /// A setting with the volume clamped to 0–200, at the centre.
    pub fn new(volume: i64, muted: bool) -> Self {
        Self {
            volume: volume.clamp(0, i64::from(MAX_VOLUME)) as u16,
            muted,
            balance: 0,
        }
    }

    /// This setting with `volume` (clamped to 0–200), keeping the mute and the balance.
    pub fn with_volume(self, volume: i64) -> Self {
        Self {
            balance: self.balance,
            ..Setting::new(volume, self.muted)
        }
    }

    /// This setting with `balance` snapped to the centre near it and clamped to -100..=100.
    pub fn with_balance(self, balance: i64) -> Self {
        let balance = balance.clamp(-i64::from(MAX_BALANCE), i64::from(MAX_BALANCE)) as i32;
        Self {
            balance: snap_balance(balance),
            ..self
        }
    }

    /// This setting with the volume at most `max`; the mute and the balance stay.
    pub fn capped(self, max: u16) -> Self {
        Self {
            volume: self.volume.min(max),
            ..self
        }
    }

    /// True at 100 %, not muted and at the centre: the app needs no volume tap.
    pub fn is_default(&self) -> bool {
        *self == Setting::default()
    }

    /// The balance as the tap takes it, -1 (full left) to 1 (full right).
    pub fn balance_factor(&self) -> f32 {
        snap_balance(self.balance) as f32 / MAX_BALANCE as f32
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

/// Why an app is never controlled. `Display` is the English reason the commands return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denial {
    /// No bundle id, so its volume could not be remembered.
    NoBundle,
    /// Toolcrab itself.
    Toolcrab,
    /// A call app: a tap can break echo cancellation and calls.
    CallApp,
    /// A music production app that manages its own audio routing.
    ProAudio,
}

impl std::fmt::Display for Denial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Denial::NoBundle => "it has no bundle id, so its volume could not be remembered",
            Denial::Toolcrab => "it is Toolcrab itself",
            Denial::CallApp => "it is a call app; changing its audio can break calls",
            Denial::ProAudio => "it is a music production app that manages its own audio",
        })
    }
}

/// Bundle id prefixes that are never tapped, with the reason.
pub const NEVER_CONTROLLED: &[(&str, Denial)] = &[
    ("us.zoom.xos", Denial::CallApp),
    ("com.microsoft.teams", Denial::CallApp),
    ("com.hnc.Discord", Denial::CallApp),
    ("com.apple.FaceTime", Denial::CallApp),
    ("com.skype.skype", Denial::CallApp),
    ("com.cisco.webexmeetingsapp", Denial::CallApp),
    ("Cisco-Systems.Spark", Denial::CallApp),
    ("com.apple.logic10", Denial::ProAudio),
    ("com.apple.mainstage", Denial::ProAudio),
    ("com.apple.garageband", Denial::ProAudio),
    ("com.ableton.live", Denial::ProAudio),
    ("com.bitwig.BitwigStudio", Denial::ProAudio),
    ("com.image-line.flstudio", Denial::ProAudio),
    ("com.avid.ProTools", Denial::ProAudio),
    ("com.cockos.reaper", Denial::ProAudio),
    ("com.presonus.studioone", Denial::ProAudio),
    ("com.steinberg.cubase", Denial::ProAudio),
];

/// Why an app with `app` (`None`: it has no id) is never controlled, if so; with
/// `allow_calls`, call apps are controlled like any other. The lists are of macOS bundle ids;
/// an app of another kind is controlled.
pub fn denial(app: Option<&AppId>, allow_calls: bool) -> Option<Denial> {
    let Some(app) = app else {
        return Some(Denial::NoBundle);
    };
    app.as_bundle()
        .and_then(|bundle_id| bundle_denial(bundle_id, allow_calls))
}

/// Why the app `bundle_id` is never controlled (Toolcrab itself, the deny-list), if so; with
/// `allow_calls`, call apps are controlled like any other.
pub fn bundle_denial(bundle_id: &str, allow_calls: bool) -> Option<Denial> {
    if bundle_id.starts_with("org.toolcrab.Toolcrab") {
        return Some(Denial::Toolcrab);
    }
    NEVER_CONTROLLED
        .iter()
        .find(|(prefix, _)| bundle_id.starts_with(prefix))
        .map(|(_, denial)| *denial)
        .filter(|denial| !(allow_calls && *denial == Denial::CallApp))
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
        .filter(|row| row.key().is_some_and(|id| id.eq_ignore_ascii_case(wanted)))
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
                        row.key().as_deref().unwrap_or("no bundle id")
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

/// An app's chosen output device: its UID and the name it had when last seen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub uid: String,
    pub name: String,
}

/// The devices apps are routed to now: the saved choices whose device is connected, is not
/// the default output (there the app plays anyway) and whose route has not failed.
pub fn active_routes(
    saved: &BTreeMap<String, Route>,
    connected: &[toolcrab_platform::OutputDevice],
    default: Option<&str>,
    failed: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    saved
        .iter()
        .filter(|(_, route)| connected.iter().any(|device| device.uid == route.uid))
        .filter(|(_, route)| Some(route.uid.as_str()) != default)
        .filter(|(app, route)| failed.get(*app) != Some(&route.uid))
        .map(|(app, route)| (app.clone(), route.uid.clone()))
        .collect()
}

/// The `side` device a `device` argument means: an exact UID, else a unique name
/// (case-insensitive).
pub fn resolve_device<'a>(
    devices: &'a [toolcrab_platform::OutputDevice],
    wanted: &str,
    side: toolcrab_platform::AudioSide,
) -> Result<&'a toolcrab_platform::OutputDevice, String> {
    let wanted = wanted.trim();
    if let Some(device) = devices.iter().find(|device| device.uid == wanted) {
        return Ok(device);
    }
    let named: Vec<&toolcrab_platform::OutputDevice> = devices
        .iter()
        .filter(|device| device.name.eq_ignore_ascii_case(wanted))
        .collect();
    match named.as_slice() {
        [device] => Ok(device),
        [] => Err(format!(
            "no {} device `{wanted}`; devices: {}",
            match side {
                toolcrab_platform::AudioSide::Output => "output",
                toolcrab_platform::AudioSide::Input => "input",
            },
            if devices.is_empty() {
                "none".to_string()
            } else {
                devices
                    .iter()
                    .map(|device| device.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        )),
        several => Err(format!(
            "`{wanted}` names several devices; use the id: {}",
            several
                .iter()
                .map(|device| device.uid.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// What a tap is for: these processes, towards this output device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapTarget {
    pub pids: Vec<Pid>,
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
/// `routes` (see `active_routes`) sends an app to another device; such an app is tapped even at
/// 100 %, so its sound can go there.
pub fn plan(
    apps: &BTreeMap<String, Vec<Pid>>,
    settings: &BTreeMap<String, Setting>,
    routes: &BTreeMap<String, String>,
    taps: &BTreeMap<String, TapTarget>,
    failed: &BTreeMap<String, TapTarget>,
    output: Option<&str>,
) -> Vec<Action> {
    let target_of = |app: &str| -> Option<TapTarget> {
        let pids = apps.get(app).filter(|pids| !pids.is_empty())?;
        let output = routes.get(app).map(String::as_str).or(output)?;
        Some(TapTarget {
            pids: pids.clone(),
            output: output.to_string(),
        })
    };
    let default_setting = Setting::default();
    let wanted = |app: &str| {
        settings
            .get(app)
            .filter(|setting| !setting.is_default())
            .or_else(|| routes.contains_key(app).then_some(&default_setting))
    };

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
    let candidates: Vec<(&String, Setting)> = settings
        .iter()
        .filter(|(_, setting)| !setting.is_default())
        .map(|(app, setting)| (app, *setting))
        .chain(
            routes
                .keys()
                .filter(|app| settings.get(*app).is_none_or(Setting::is_default))
                .map(|app| (app, default_setting)),
        )
        .collect();
    for (app, setting) in candidates {
        if taps.contains_key(app) {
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
            app_id: bundle.map(AppId::parse),
            pid: Pid(1),
            playing: false,
            pids: vec![Pid(1)],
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
    fn the_range_goes_to_200_only_where_the_boost_works_and_is_allowed() {
        use toolcrab_platform::Support;
        let native = Capabilities::ALL.with(Capability::DelayedBoost, Support::Absent);
        assert_eq!(
            max_volume(&native, false),
            200,
            "macOS and Linux: no switch"
        );
        assert_eq!(max_volume(&native, true), 200);
        let switched = Capabilities::ALL;
        assert_eq!(max_volume(&switched, false), 100, "Windows, the switch off");
        assert_eq!(max_volume(&switched, true), 200);
        let none = Capabilities::ALL.with(Capability::AppBoost, Support::Absent);
        assert_eq!(max_volume(&none, true), 100, "no process loopback");
        assert_eq!(max_volume(&none, false), 100);
        assert_eq!(max_volume(&Capabilities::NONE, true), 100);
    }

    #[test]
    fn a_capped_setting_keeps_its_mute_and_balance() {
        let setting = Setting::new(150, true).with_balance(-30);
        assert_eq!(
            setting.capped(100),
            Setting {
                volume: 100,
                ..setting
            }
        );
        assert_eq!(setting.capped(200), setting);
        assert_eq!(Setting::new(60, false).capped(100).volume, 60);
        assert!(Setting::new(150, false).capped(100).is_default());
        assert_eq!(Setting::new(150, false).capped(100).gain(), 1.0);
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
    fn a_tap_is_needed_off_100_percent_or_off_centre() {
        for volume in [0, 1, 50, 99, 100, 101, 200] {
            for balance in [-100, -5, 0, 5, 100] {
                let setting = Setting::new(volume, false).with_balance(balance);
                let needs_tap = volume != 100 || balance != 0;
                assert_eq!(!setting.is_default(), needs_tap, "{volume}% {balance}");
            }
        }
        assert!(
            Setting::new(100, false).with_balance(4).is_default(),
            "snapped to the centre"
        );
    }

    #[test]
    fn balance_is_snapped_clamped_and_kept_by_volume_changes() {
        let at = |balance: i64| Setting::default().with_balance(balance).balance;
        assert_eq!(at(0), 0);
        assert_eq!(at(4), 0);
        assert_eq!(at(-4), 0);
        assert_eq!(at(5), 5);
        assert_eq!(at(-30), -30);
        assert_eq!(at(100), 100);
        assert_eq!(at(101), 100);
        assert_eq!(at(i64::MIN), -100);
        assert_eq!(at(i64::MAX), 100);
        let setting = Setting::new(50, true).with_balance(-40);
        assert_eq!(
            setting.with_volume(150),
            Setting {
                volume: 150,
                ..setting
            }
        );
        assert_eq!(setting.with_volume(999).volume, 200);
        assert_eq!(setting.with_balance(0).volume, 50, "the volume stays");
    }

    #[test]
    fn balance_factor_spans_minus_one_to_one() {
        let factor = |balance: i64| Setting::default().with_balance(balance).balance_factor();
        assert_eq!(factor(-100), -1.0);
        assert_eq!(factor(-50), -0.5);
        assert_eq!(factor(0), 0.0);
        assert_eq!(factor(25), 0.25);
        assert_eq!(factor(100), 1.0);
        let wild = Setting {
            balance: 999,
            ..Setting::default()
        };
        assert_eq!(
            wild.balance_factor(),
            1.0,
            "a value set directly is clamped"
        );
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
        let reason = |bundle: Option<&str>| {
            let row = row("x", bundle, true);
            denial(row.app_id.as_ref(), false).map(|denial| denial.to_string())
        };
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
        assert_eq!(
            reason(Some("desktop:us.zoom.xos")),
            None,
            "the lists are of bundle ids"
        );
        assert_eq!(reason(Some("exe:/usr/bin/zoom")), None);
    }

    #[test]
    fn allowing_calls_frees_every_call_app_and_nothing_else() {
        for (bundle_id, listed) in NEVER_CONTROLLED {
            assert_eq!(
                bundle_denial(bundle_id, false),
                Some(*listed),
                "{bundle_id}"
            );
            let allowed = bundle_denial(bundle_id, true);
            if *listed == Denial::CallApp {
                assert_eq!(allowed, None, "{bundle_id}");
            } else {
                assert_eq!(allowed, Some(*listed), "{bundle_id}");
            }
        }
        assert_eq!(bundle_denial("com.microsoft.teams2", true), None, "prefix");
        assert_eq!(
            bundle_denial("org.toolcrab.Toolcrab", true),
            Some(Denial::Toolcrab)
        );
        assert_eq!(
            bundle_denial("com.apple.logic10", true),
            Some(Denial::ProAudio)
        );
        assert_eq!(denial(None, true), Some(Denial::NoBundle));
        assert_eq!(denial(Some(&AppId::bundle("us.zoom.xos")), true), None);
        assert_eq!(
            denial(Some(&AppId::bundle("us.zoom.xos")), false),
            Some(Denial::CallApp)
        );
        assert_eq!(bundle_denial("com.google.Chrome", true), None);
        assert_eq!(bundle_denial("com.google.Chrome", false), None);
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
            resolve(&rows, "com.two.Player").unwrap().app_id,
            Some(AppId::bundle("com.two.Player"))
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

    fn device(uid: &str, name: &str) -> toolcrab_platform::OutputDevice {
        toolcrab_platform::OutputDevice {
            uid: uid.into(),
            name: name.into(),
            transport: toolcrab_platform::Transport::Other,
        }
    }

    fn route(uid: &str) -> Route {
        Route {
            uid: uid.into(),
            name: format!("{uid} name"),
        }
    }

    #[test]
    fn active_routes_need_a_connected_device_other_than_the_default() {
        let saved = map(&[
            ("a", route("desk")),
            ("b", route("gone")),
            ("c", route("speakers")),
        ]);
        let connected = [device("speakers", "Speakers"), device("desk", "Desk")];
        assert_eq!(
            active_routes(&saved, &connected, Some("speakers"), &BTreeMap::new()),
            map(&[("a", "desk".to_string())]),
            "gone: plays on the default; on the default anyway: no route"
        );
        assert_eq!(
            active_routes(&saved, &connected, Some("desk"), &BTreeMap::new()),
            map(&[("c", "speakers".to_string())]),
            "the default moved to the routed device"
        );
        let failed = map(&[("a", "desk".to_string())]);
        assert!(active_routes(&saved, &connected, Some("speakers"), &failed).is_empty());
        assert!(
            active_routes(&saved, &[], None, &BTreeMap::new()).is_empty(),
            "no devices"
        );
    }

    #[test]
    fn devices_are_found_by_id_or_a_unique_name() {
        use toolcrab_platform::AudioSide::{Input, Output};
        let devices = [
            device("uid-1", "Speakers"),
            device("uid-2", "Headset"),
            device("uid-3", "Headset"),
        ];
        assert_eq!(
            resolve_device(&devices, "uid-2", Output).unwrap().uid,
            "uid-2"
        );
        assert_eq!(
            resolve_device(&devices, " speakers ", Output).unwrap().uid,
            "uid-1"
        );
        let twice = resolve_device(&devices, "Headset", Output).unwrap_err();
        assert!(
            twice.contains("uid-2") && twice.contains("uid-3"),
            "{twice}"
        );
        let missing = resolve_device(&devices, "nope", Output).unwrap_err();
        assert!(
            missing.contains("Speakers") && missing.contains("no output device"),
            "{missing}"
        );
        let missing = resolve_device(&devices, "nope", Input).unwrap_err();
        assert!(missing.contains("no input device"), "{missing}");
        assert!(
            resolve_device(&[], "x", Input)
                .unwrap_err()
                .contains("none")
        );
    }

    #[test]
    fn a_routed_app_is_tapped_even_at_100_percent_and_to_its_device() {
        let apps = map(&[("a", pids_of(&[1])), ("b", pids_of(&[2]))]);
        let routes = map(&[("a", "desk".to_string())]);
        assert_eq!(
            plan(
                &apps,
                &BTreeMap::new(),
                &routes,
                &BTreeMap::new(),
                &BTreeMap::new(),
                Some("out")
            ),
            [Action::Create {
                app: "a".into(),
                target: target(&[1], "desk"),
                gain: 1.0
            }]
        );
        let settings = map(&[("b", Setting::new(50, false))]);
        let two = map(&[("a", "desk".to_string()), ("b", "tv".to_string())]);
        let actions = plan(
            &apps,
            &settings,
            &two,
            &BTreeMap::new(),
            &BTreeMap::new(),
            Some("out"),
        );
        assert_eq!(actions.len(), 2, "two apps to two devices");
        assert!(actions.contains(&Action::Create {
            app: "b".into(),
            target: target(&[2], "tv"),
            gain: Setting::new(50, false).gain()
        }));
    }

    #[test]
    fn a_route_that_goes_rebuilds_to_the_default_or_removes_the_tap() {
        let apps = map(&[("a", pids_of(&[1])), ("b", pids_of(&[2]))]);
        let taps = map(&[("a", target(&[1], "desk")), ("b", target(&[2], "desk"))]);
        let settings = map(&[("b", Setting::new(50, false))]);
        let actions = plan(
            &apps,
            &settings,
            &BTreeMap::new(),
            &taps,
            &BTreeMap::new(),
            Some("out"),
        );
        assert!(
            actions.contains(&Action::Destroy { app: "a".into() }),
            "100 %: no tap needed"
        );
        assert!(
            actions.contains(&Action::Rebuild {
                app: "b".into(),
                target: target(&[2], "out"),
                gain: Setting::new(50, false).gain()
            }),
            "a volume keeps its tap, now on the default"
        );
    }

    fn pids_of(raw: &[u32]) -> Vec<Pid> {
        raw.iter().copied().map(Pid).collect()
    }

    fn target(pids: &[u32], output: &str) -> TapTarget {
        TapTarget {
            pids: pids_of(pids),
            output: output.into(),
        }
    }

    #[test]
    fn default_settings_create_nothing() {
        let apps = map(&[("a", pids_of(&[1]))]);
        let settings = map(&[("a", Setting::default())]);
        assert_eq!(
            plan(
                &apps,
                &settings,
                &BTreeMap::new(),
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
                &BTreeMap::new(),
                Some("out")
            ),
            []
        );
    }

    #[test]
    fn non_default_setting_of_a_present_app_creates_a_tap() {
        let apps = map(&[("a", pids_of(&[1, 2])), ("b", pids_of(&[3]))]);
        let settings = map(&[("a", Setting::new(20, false))]);
        assert_eq!(
            plan(
                &apps,
                &settings,
                &BTreeMap::new(),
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
                &BTreeMap::new(),
                Some("out")
            ),
            []
        );
        let gone = map(&[("a", Vec::<Pid>::new())]);
        assert_eq!(
            plan(
                &gone,
                &settings,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeMap::new(),
                Some("out")
            ),
            []
        );
    }

    #[test]
    fn no_output_device_creates_nothing_and_removes_taps() {
        let apps = map(&[("a", pids_of(&[1]))]);
        let settings = map(&[
            ("a", Setting::new(20, false)),
            ("b", Setting::new(30, false)),
        ]);
        let taps = map(&[("a", target(&[1], "out"))]);
        assert_eq!(
            plan(
                &apps,
                &settings,
                &BTreeMap::new(),
                &taps,
                &BTreeMap::new(),
                None
            ),
            [Action::Destroy { app: "a".into() }]
        );
    }

    #[test]
    fn unchanged_tap_only_gets_its_gain() {
        let apps = map(&[("a", pids_of(&[1]))]);
        let settings = map(&[("a", Setting::new(150, false))]);
        let taps = map(&[("a", target(&[1], "out"))]);
        assert_eq!(
            plan(
                &apps,
                &settings,
                &BTreeMap::new(),
                &taps,
                &BTreeMap::new(),
                Some("out")
            ),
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
        for pids in [&[1, 2][..], &[2]] {
            let apps = map(&[("a", pids_of(pids))]);
            assert_eq!(
                plan(
                    &apps,
                    &settings,
                    &BTreeMap::new(),
                    &taps,
                    &BTreeMap::new(),
                    Some("out")
                ),
                [Action::Rebuild {
                    app: "a".into(),
                    target: target(pids, "out"),
                    gain: 0.25
                }],
                "{pids:?}"
            );
        }
    }

    #[test]
    fn output_change_rebuilds_every_tap() {
        let apps = map(&[("a", pids_of(&[1])), ("b", pids_of(&[2]))]);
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
                &BTreeMap::new(),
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
                &BTreeMap::new(),
                &taps,
                &BTreeMap::new(),
                Some("out")
            ),
            [Action::Destroy { app: "a".into() }],
            "quit"
        );
        let apps = map(&[("a", pids_of(&[1]))]);
        let reset = map(&[("a", Setting::default())]);
        assert_eq!(
            plan(
                &apps,
                &reset,
                &BTreeMap::new(),
                &taps,
                &BTreeMap::new(),
                Some("out")
            ),
            [Action::Destroy { app: "a".into() }],
            "reset"
        );
        assert_eq!(
            plan(
                &apps,
                &BTreeMap::new(),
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
        let apps = map(&[("a", pids_of(&[1]))]);
        let settings = map(&[("a", Setting::new(20, false))]);
        let failed = map(&[("a", target(&[1], "out"))]);
        assert_eq!(
            plan(
                &apps,
                &settings,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &failed,
                Some("out")
            ),
            [],
            "same target"
        );
        assert_eq!(
            plan(
                &apps,
                &settings,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &failed,
                Some("other")
            )
            .len(),
            1,
            "output changed"
        );
        let more = map(&[("a", pids_of(&[1, 2]))]);
        assert_eq!(
            plan(
                &more,
                &settings,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &failed,
                Some("out")
            )
            .len(),
            1,
            "pids changed"
        );
    }

    #[test]
    fn mixed_plan_in_bundle_id_order() {
        let apps = map(&[
            ("a", pids_of(&[1])),
            ("b", pids_of(&[2])),
            ("c", pids_of(&[3])),
        ]);
        let settings = map(&[
            ("a", Setting::new(150, false)),
            ("c", Setting::new(0, false)),
        ]);
        let taps = map(&[("a", target(&[1], "out")), ("b", target(&[2], "out"))]);
        assert_eq!(
            plan(
                &apps,
                &settings,
                &BTreeMap::new(),
                &taps,
                &BTreeMap::new(),
                Some("out")
            ),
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
