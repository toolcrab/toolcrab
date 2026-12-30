//! Passive level meters: which apps get one, how long the UI's request lasts, and how a peak
//! becomes the smoothed level the mixer draws. Pure logic.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use toolcrab_platform::{AudioSide, Permission, TapError};

use super::volume::{Remedy, TapTarget, remedy};

/// Meters run while the UI renewed its request within this time, so they stop well within a
/// second after it is hidden.
pub const METER_LEASE: Duration = Duration::from_millis(600);

/// Peaks below this many dB under full scale show as level 0.
pub const LEVEL_FLOOR_DB: f32 = -50.0;
/// How fast a shown level falls after the sound gets quieter, per second (0–1 scale).
pub const LEVEL_RELEASE_PER_SECOND: f32 = 1.5;

/// A failed tap is tried again after 1 s, then 2, 4, 8, 16 and at most every 30 s.
pub const RETRY_FIRST: Duration = Duration::from_secs(1);
pub const RETRY_MAX: Duration = Duration::from_secs(30);

/// A tap (meter or volume) that could not start, and when to try it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedStart {
    pub target: TapTarget,
    /// Failed starts in a row on this target (at least 1).
    pub attempts: u32,
    /// `None`: no retry can help ([`Remedy::Nothing`]).
    pub retry_at: Option<Instant>,
}

impl FailedStart {
    /// What the log says about the next try.
    pub fn next_try(&self) -> String {
        match self.retry_at {
            Some(_) => format!("trying again in {:?}", retry_delay(self.attempts)),
            None => "not trying again".into(),
        }
    }
}

/// The wait before the next try after `attempts` failures in a row.
pub fn retry_delay(attempts: u32) -> Duration {
    let doublings = attempts.saturating_sub(1).min(16);
    (RETRY_FIRST * 2u32.pow(doublings)).min(RETRY_MAX)
}

/// The record after a start on `target` that failed with `error` at `now`: the count goes on for
/// the same target and starts over for a new one.
pub fn record_failure(
    previous: Option<&FailedStart>,
    target: TapTarget,
    error: &TapError,
    now: Instant,
) -> FailedStart {
    let attempts = match previous {
        Some(previous) if previous.target == target => previous.attempts.saturating_add(1),
        _ => 1,
    };
    FailedStart {
        retry_at: (remedy(error) != Remedy::Nothing).then(|| now + retry_delay(attempts)),
        target,
        attempts,
    }
}

/// The failed targets still waiting at `now`; the others may be tried again.
pub fn waiting_targets(
    failed: &BTreeMap<String, FailedStart>,
    now: Instant,
) -> BTreeMap<String, TapTarget> {
    failed
        .iter()
        .filter(|(_, failed)| failed.retry_at.is_none_or(|at| now < at))
        .map(|(app, failed)| (app.clone(), failed.target.clone()))
        .collect()
}

/// Keeps only the failures whose target is still the one `wanted` for that app. A plan never
/// retries any other, so its retry time, once past, would wake the controller at once forever.
pub fn keep_wanted<'a>(
    failed: &mut BTreeMap<String, FailedStart>,
    wanted: impl Fn(&str) -> Option<&'a TapTarget>,
) {
    failed.retain(|app, failed| wanted(app) == Some(&failed.target));
}

/// How long until the first of `failed` may be tried again (zero when one is due already);
/// `None` without one to try again.
pub fn next_retry<'a>(
    failed: impl IntoIterator<Item = &'a FailedStart>,
    now: Instant,
) -> Option<Duration> {
    failed
        .into_iter()
        .filter_map(|failed| Some(failed.retry_at?.saturating_duration_since(now)))
        .min()
}

/// One step to bring the meters in line with what is wanted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeterAction {
    Create { app: String, target: TapTarget },
    Destroy { app: String },
}

pub use toolcrab_core::lease::lease_active;

/// The steps from the `current` meters to the wanted ones. `playing` maps each controllable
/// app with an open output stream to its pids; apps in `volume_taps` already have a volume
/// tap (whose meter is used instead, so they never get a second tap); `failed` holds targets
/// whose meter could not start and must wait (see [`waiting_targets`]); a changed target is
/// tried at once. Without `metering` or an output device every meter goes.
pub fn plan_meters(
    playing: &BTreeMap<String, Vec<toolcrab_platform::Pid>>,
    volume_taps: &BTreeSet<String>,
    current: &BTreeMap<String, TapTarget>,
    failed: &BTreeMap<String, TapTarget>,
    metering: bool,
    output: Option<&str>,
) -> Vec<MeterAction> {
    let wanted = wanted_meters(playing, volume_taps, metering, output);
    let mut actions = Vec::new();
    for (app, target) in current {
        let wanted = wanted.get(app);
        if wanted != Some(target) {
            actions.push(MeterAction::Destroy { app: app.clone() });
            if let Some(target) = wanted
                && failed.get(app) != Some(target)
            {
                actions.push(MeterAction::Create {
                    app: app.clone(),
                    target: target.clone(),
                });
            }
        }
    }
    for (app, target) in &wanted {
        if !current.contains_key(app) && failed.get(app) != Some(target) {
            actions.push(MeterAction::Create {
                app: app.clone(),
                target: target.clone(),
            });
        }
    }
    actions
}

/// The meter each app should have now (see [`plan_meters`] for the arguments).
pub fn wanted_meters(
    playing: &BTreeMap<String, Vec<toolcrab_platform::Pid>>,
    volume_taps: &BTreeSet<String>,
    metering: bool,
    output: Option<&str>,
) -> BTreeMap<String, TapTarget> {
    let Some(output) = output.filter(|_| metering) else {
        return BTreeMap::new();
    };
    playing
        .iter()
        .filter(|(app, pids)| !pids.is_empty() && !volume_taps.contains(*app))
        .map(|(app, pids)| {
            let target = TapTarget {
                pids: pids.clone(),
                output: output.to_string(),
                routed: false,
            };
            (app.clone(), target)
        })
        .collect()
}

/// A peak (1.0 = full scale) on a 0–1 scale that follows loudness: decibels from
/// [`LEVEL_FLOOR_DB`] (0) to 0 dB (1), clamped.
pub fn display_level(peak: f32) -> f32 {
    if !peak.is_finite() || peak <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * peak.log10();
    ((db - LEVEL_FLOOR_DB) / -LEVEL_FLOOR_DB).clamp(0.0, 1.0)
}

/// The next shown level: it jumps up at once to a louder `peak` (fast attack) and falls by at
/// most [`LEVEL_RELEASE_PER_SECOND`] × `elapsed` towards a quieter one (slow release).
pub fn smooth(previous: f32, peak: f32, elapsed: Duration) -> f32 {
    let target = display_level(peak);
    if target >= previous {
        return target;
    }
    let fallen = previous - LEVEL_RELEASE_PER_SECOND * elapsed.as_secs_f32();
    fallen.max(target)
}

/// What decides which device levels (the master rows' meters) run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LevelWants {
    /// A surface showing the sound panel renewed its lease ([`lease_active`]).
    pub shown: bool,
    /// The panel's device controls (the master rows) are open; closed, no device level runs.
    pub controls_open: bool,
    /// The user turned the microphone part on (off by default).
    pub mic_on: bool,
    /// This OS measures the default output / input
    /// ([`toolcrab_platform::Capability::OutputLevel`],
    /// [`toolcrab_platform::Capability::InputLevel`]).
    pub output_level: bool,
    pub input_level: bool,
}

/// A change to the running device levels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LevelAction {
    /// Start measuring `side`, whose default device is the given one.
    Start(AudioSide, String),
    Stop(AudioSide),
}

/// The changes that make the running levels (`running`: side → device it measures) match
/// `wants` and the default devices. A changed default is stopped, then started on the new one.
/// The microphone is never recorded unless the panel shows with its device controls open and
/// the user turned it on.
pub fn plan_levels(
    wants: LevelWants,
    default_output: Option<&str>,
    default_input: Option<&str>,
    running: &BTreeMap<AudioSide, String>,
) -> Vec<LevelAction> {
    let shown = wants.shown && wants.controls_open;
    let wanted = [
        (
            AudioSide::Output,
            default_output.filter(|_| shown && wants.output_level),
        ),
        (
            AudioSide::Input,
            default_input.filter(|_| shown && wants.mic_on && wants.input_level),
        ),
    ];
    let mut actions = Vec::new();
    for (side, device) in wanted {
        let current = running.get(&side).map(String::as_str);
        if current == device {
            continue;
        }
        if current.is_some() {
            actions.push(LevelAction::Stop(side));
        }
        if let Some(device) = device {
            actions.push(LevelAction::Start(side, device.to_string()));
        }
    }
    actions
}

/// How often a level waiting for the answer to the microphone prompt is tried again.
pub const ANSWER_POLL: Duration = Duration::from_secs(1);

/// A device level as the controller keeps it: the device measured and how its start went.
pub type DeviceLevel<T> = (String, Result<T, TapError>);

/// Whether a level waits for the answer to the microphone prompt (see [`ANSWER_POLL`]).
pub fn awaiting_answer<T>(levels: &BTreeMap<AudioSide, DeviceLevel<T>>) -> bool {
    levels
        .values()
        .any(|(_, level)| matches!(level, Err(TapError::MicrophoneAccessPending)))
}

/// Why the level of `side` did not start, from the source's `error` and the `microphone`
/// permission read then: a microphone that failed while the permission reads blocked is
/// [`TapError::NoMicrophoneAccess`], so the notice that leads to its settings shows.
pub fn level_reason(side: AudioSide, error: TapError, microphone: Permission) -> TapError {
    let blocked = microphone == Permission::Missing { can_request: false };
    match error {
        TapError::Failed { .. } | TapError::Refused { .. } | TapError::NoAudioThread
            if side == AudioSide::Input && blocked =>
        {
            TapError::NoMicrophoneAccess
        }
        error => error,
    }
}

/// [`plan_levels`] for the controller's `levels`. A failed level stays failed until its device
/// changes or the panel shows again, except one waiting for the prompt's answer and one refused
/// access while the permission read missing that now reads allowed (`mic_regained`): they are
/// started again while still wanted, so they run as soon as access is granted.
pub fn plan_device_levels<T>(
    wants: LevelWants,
    default_output: Option<&str>,
    default_input: Option<&str>,
    levels: &BTreeMap<AudioSide, DeviceLevel<T>>,
    mic_regained: bool,
) -> Vec<LevelAction> {
    let running = levels
        .iter()
        .map(|(side, (device, _))| (*side, device.clone()))
        .collect();
    let mut actions = plan_levels(wants, default_output, default_input, &running);
    for (side, (device, level)) in levels {
        let planned = actions.iter().any(|action| match action {
            LevelAction::Start(planned, _) | LevelAction::Stop(planned) => planned == side,
        });
        let retry = match level {
            Err(TapError::MicrophoneAccessPending) => true,
            Err(TapError::NoMicrophoneAccess) => mic_regained,
            _ => false,
        };
        if !planned && retry {
            actions.push(LevelAction::Start(*side, device.clone()));
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_platform::Pid;

    const ALL: LevelWants = LevelWants {
        shown: true,
        controls_open: true,
        mic_on: true,
        output_level: true,
        input_level: true,
    };

    fn running(sides: &[(AudioSide, &str)]) -> BTreeMap<AudioSide, String> {
        sides
            .iter()
            .map(|(side, device)| (*side, (*device).to_string()))
            .collect()
    }

    fn start(side: AudioSide, device: &str) -> LevelAction {
        LevelAction::Start(side, device.into())
    }

    #[test]
    fn showing_the_panel_starts_both_levels_and_hiding_it_stops_them() {
        use AudioSide::*;
        let none = running(&[]);
        assert_eq!(
            plan_levels(ALL, Some("spk"), Some("mic"), &none),
            [start(Output, "spk"), start(Input, "mic")]
        );
        let both = running(&[(Output, "spk"), (Input, "mic")]);
        assert!(
            plan_levels(ALL, Some("spk"), Some("mic"), &both).is_empty(),
            "kept"
        );
        let hidden = LevelWants {
            shown: false,
            ..ALL
        };
        assert_eq!(
            plan_levels(hidden, Some("spk"), Some("mic"), &both),
            [LevelAction::Stop(Output), LevelAction::Stop(Input)]
        );
        assert!(plan_levels(hidden, Some("spk"), Some("mic"), &none).is_empty());
    }

    #[test]
    fn closed_device_controls_measure_nothing_even_with_listening_on() {
        use AudioSide::*;
        let closed = LevelWants {
            controls_open: false,
            ..ALL
        };
        let none = running(&[]);
        assert!(
            plan_levels(closed, Some("spk"), Some("mic"), &none).is_empty(),
            "shown and listening, but closed: no level starts"
        );
        let both = running(&[(Output, "spk"), (Input, "mic")]);
        assert_eq!(
            plan_levels(closed, Some("spk"), Some("mic"), &both),
            [LevelAction::Stop(Output), LevelAction::Stop(Input)],
            "closing stops both at once"
        );
        assert_eq!(
            plan_levels(ALL, Some("spk"), Some("mic"), &none),
            [start(Output, "spk"), start(Input, "mic")],
            "opening again starts both"
        );
        let closed_hidden = LevelWants {
            shown: false,
            ..closed
        };
        assert!(plan_levels(closed_hidden, Some("spk"), Some("mic"), &none).is_empty());
        assert!(
            plan_levels(LevelWants::default(), Some("spk"), Some("mic"), &none).is_empty(),
            "the default wants nothing"
        );
    }

    #[test]
    fn the_microphone_is_recorded_only_when_turned_on() {
        use AudioSide::*;
        let off = LevelWants {
            mic_on: false,
            ..ALL
        };
        assert_eq!(
            plan_levels(off, Some("spk"), Some("mic"), &running(&[])),
            [start(Output, "spk")],
            "off by default: the speakers only"
        );
        let both = running(&[(Output, "spk"), (Input, "mic")]);
        assert_eq!(
            plan_levels(off, Some("spk"), Some("mic"), &both),
            [LevelAction::Stop(Input)],
            "turning it off while shown stops it at once"
        );
        assert_eq!(
            plan_levels(ALL, Some("spk"), Some("mic"), &running(&[(Output, "spk")])),
            [start(Input, "mic")],
            "turning it on while shown starts it at once"
        );
    }

    #[test]
    fn a_new_default_device_restarts_its_level_and_a_gone_one_stops_it() {
        use AudioSide::*;
        let both = running(&[(Output, "spk"), (Input, "mic")]);
        assert_eq!(
            plan_levels(ALL, Some("spk"), Some("usb-mic"), &both),
            [LevelAction::Stop(Input), start(Input, "usb-mic")]
        );
        assert_eq!(
            plan_levels(ALL, Some("hdmi"), Some("mic"), &both),
            [LevelAction::Stop(Output), start(Output, "hdmi")]
        );
        assert_eq!(
            plan_levels(ALL, None, None, &both),
            [LevelAction::Stop(Output), LevelAction::Stop(Input)],
            "no device: nothing to measure"
        );
    }

    #[test]
    fn an_absent_capability_never_starts_its_level() {
        use AudioSide::*;
        let no_input = LevelWants {
            input_level: false,
            ..ALL
        };
        assert_eq!(
            plan_levels(no_input, Some("spk"), Some("mic"), &running(&[])),
            [start(Output, "spk")]
        );
        let neither = LevelWants {
            output_level: false,
            ..no_input
        };
        assert!(plan_levels(neither, Some("spk"), Some("mic"), &running(&[])).is_empty());
    }

    /// Applies `actions` to the controller's `levels`, each start answered by `answer`; the
    /// number of starts.
    fn apply(
        levels: &mut BTreeMap<AudioSide, DeviceLevel<()>>,
        actions: Vec<LevelAction>,
        answer: &Result<(), TapError>,
    ) -> usize {
        let mut starts = 0;
        for action in actions {
            match action {
                LevelAction::Stop(side) => {
                    levels.remove(&side);
                }
                LevelAction::Start(side, device) => {
                    starts += 1;
                    levels.insert(side, (device, answer.clone()));
                }
            }
        }
        starts
    }

    const PENDING: Result<(), TapError> = Err(TapError::MicrophoneAccessPending);
    const DENIED: Result<(), TapError> = Err(TapError::NoMicrophoneAccess);
    const MIC_ONLY: LevelWants = LevelWants {
        output_level: false,
        ..ALL
    };

    fn plan_mic(levels: &BTreeMap<AudioSide, DeviceLevel<()>>) -> Vec<LevelAction> {
        plan_device_levels(MIC_ONLY, None, Some("mic"), levels, false)
    }

    /// One reconcile of the microphone level, its starts answered by `answer`.
    fn step(
        levels: &mut BTreeMap<AudioSide, DeviceLevel<()>>,
        answer: &Result<(), TapError>,
    ) -> usize {
        let actions = plan_mic(levels);
        apply(levels, actions, answer)
    }

    #[test]
    fn a_granted_prompt_starts_the_microphone_once_without_another_show() {
        let mut levels = BTreeMap::new();
        assert_eq!(step(&mut levels, &PENDING), 1, "the prompt");
        assert!(awaiting_answer(&levels));
        assert_eq!(step(&mut levels, &PENDING), 1, "waiting");
        assert_eq!(step(&mut levels, &Ok(())), 1, "granted");
        assert!(!awaiting_answer(&levels));
        assert!(plan_mic(&levels).is_empty(), "running: never started twice");
    }

    #[test]
    fn a_denied_prompt_stops_the_tries() {
        let mut levels = BTreeMap::new();
        step(&mut levels, &PENDING);
        assert_eq!(step(&mut levels, &DENIED), 1);
        assert!(!awaiting_answer(&levels));
        assert!(plan_mic(&levels).is_empty(), "denied: not asked again");
        assert_eq!(
            plan_device_levels(MIC_ONLY, None, Some("usb-mic"), &levels, false),
            [
                LevelAction::Stop(AudioSide::Input),
                start(AudioSide::Input, "usb-mic")
            ],
            "a new device is tried once"
        );
    }

    #[test]
    fn a_hidden_panel_closed_controls_or_listening_off_while_waiting_starts_nothing() {
        let hidden = LevelWants {
            shown: false,
            ..MIC_ONLY
        };
        let off = LevelWants {
            mic_on: false,
            ..MIC_ONLY
        };
        let closed = LevelWants {
            controls_open: false,
            ..MIC_ONLY
        };
        for wants in [hidden, off, closed] {
            let mut levels = BTreeMap::new();
            step(&mut levels, &PENDING);
            let actions = plan_device_levels(wants, None, Some("mic"), &levels, false);
            assert_eq!(actions, [LevelAction::Stop(AudioSide::Input)], "{wants:?}");
            assert_eq!(apply(&mut levels, actions, &Ok(())), 0);
            assert!(
                levels.is_empty() && !awaiting_answer(&levels),
                "no more polls"
            );
            assert!(plan_device_levels(wants, None, Some("mic"), &levels, false).is_empty());
        }
    }

    #[test]
    fn only_the_waiting_side_is_tried_again() {
        use AudioSide::*;
        let levels: BTreeMap<_, DeviceLevel<()>> = [
            (Output, ("spk".to_string(), Err(TapError::NoOutputDevice))),
            (Input, ("mic".to_string(), PENDING)),
        ]
        .into();
        assert_eq!(
            plan_device_levels(ALL, Some("spk"), Some("mic"), &levels, false),
            [start(Input, "mic")]
        );
        assert_eq!(
            plan_device_levels(ALL, Some("spk"), Some("usb-mic"), &levels, false),
            [LevelAction::Stop(Input), start(Input, "usb-mic")],
            "a new device while waiting: one start, on it"
        );
    }

    fn target(pids: &[u32]) -> TapTarget {
        TapTarget {
            pids: pids.iter().copied().map(Pid).collect(),
            output: "speakers".into(),
            routed: false,
        }
    }

    fn playing(apps: &[(&str, &[u32])]) -> BTreeMap<String, Vec<Pid>> {
        apps.iter()
            .map(|(app, pids)| (app.to_string(), target(pids).pids))
            .collect()
    }

    fn create(app: &str, pids: &[u32]) -> MeterAction {
        MeterAction::Create {
            app: app.into(),
            target: target(pids),
        }
    }

    fn destroy(app: &str) -> MeterAction {
        MeterAction::Destroy { app: app.into() }
    }

    const NONE: &BTreeSet<String> = &BTreeSet::new();

    #[test]
    fn every_playing_app_gets_a_meter_while_metering() {
        let apps = playing(&[("a", &[1]), ("b", &[2, 3])]);
        assert_eq!(
            plan_meters(
                &apps,
                NONE,
                &BTreeMap::new(),
                &BTreeMap::new(),
                true,
                Some("speakers")
            ),
            [create("a", &[1]), create("b", &[2, 3])]
        );
    }

    #[test]
    fn nothing_is_metered_without_the_request_or_an_output() {
        let apps = playing(&[("a", &[1])]);
        let none = BTreeMap::new();
        assert!(plan_meters(&apps, NONE, &none, &none, false, Some("speakers")).is_empty());
        assert!(plan_meters(&apps, NONE, &none, &none, true, None).is_empty());
        let current = BTreeMap::from([("a".to_string(), target(&[1]))]);
        assert_eq!(
            plan_meters(&apps, NONE, &current, &none, false, Some("speakers")),
            [destroy("a")],
            "the request ran out"
        );
    }

    #[test]
    fn an_app_with_a_volume_tap_gets_no_second_tap() {
        let apps = playing(&[("a", &[1])]);
        let volume = BTreeSet::from(["a".to_string()]);
        let none = BTreeMap::new();
        assert!(plan_meters(&apps, &volume, &none, &none, true, Some("speakers")).is_empty());
        let current = BTreeMap::from([("a".to_string(), target(&[1]))]);
        assert_eq!(
            plan_meters(&apps, &volume, &current, &none, true, Some("speakers")),
            [destroy("a")],
            "the meter goes before the volume tap starts"
        );
    }

    #[test]
    fn an_unchanged_meter_stays_and_a_changed_one_is_rebuilt() {
        let current = BTreeMap::from([("a".to_string(), target(&[1]))]);
        let none = BTreeMap::new();
        let same = playing(&[("a", &[1])]);
        assert!(plan_meters(&same, NONE, &current, &none, true, Some("speakers")).is_empty());
        let helper = playing(&[("a", &[1, 2])]);
        assert_eq!(
            plan_meters(&helper, NONE, &current, &none, true, Some("speakers")),
            [destroy("a"), create("a", &[1, 2])]
        );
    }

    #[test]
    fn a_stopped_stream_removes_its_meter() {
        let current = BTreeMap::from([("a".to_string(), target(&[1]))]);
        let none = BTreeMap::new();
        assert_eq!(
            plan_meters(
                &BTreeMap::new(),
                NONE,
                &current,
                &none,
                true,
                Some("speakers")
            ),
            [destroy("a")]
        );
    }

    #[test]
    fn a_failed_meter_is_not_retried_until_its_target_changes() {
        let failed = BTreeMap::from([("a".to_string(), target(&[1]))]);
        let none = BTreeMap::new();
        let same = playing(&[("a", &[1])]);
        assert!(plan_meters(&same, NONE, &none, &failed, true, Some("speakers")).is_empty());
        let changed = playing(&[("a", &[1, 2])]);
        assert_eq!(
            plan_meters(&changed, NONE, &none, &failed, true, Some("speakers")),
            [create("a", &[1, 2])]
        );
    }

    #[test]
    fn retry_delay_doubles_from_one_second_up_to_thirty() {
        let secs = |attempts| retry_delay(attempts).as_secs();
        assert_eq!([1, 2, 3, 4, 5].map(secs), [1, 2, 4, 8, 16]);
        assert_eq!(secs(6), 30, "32 is capped");
        assert_eq!(secs(1000), 30);
        assert_eq!(secs(u32::MAX), 30, "no overflow");
        assert_eq!(secs(0), 1, "treated as the first");
    }

    #[test]
    fn failures_count_on_for_one_target_and_start_over_for_a_new_one() {
        let now = Instant::now();
        let first = gone(None, &[1], now);
        assert_eq!(
            (first.attempts, first.retry_at),
            (1, Some(now + RETRY_FIRST))
        );
        let second = gone(Some(&first), &[1], now);
        assert_eq!(
            (second.attempts, second.retry_at),
            (2, Some(now + Duration::from_secs(2)))
        );
        assert_eq!(second.next_try(), "trying again in 2s");
        let moved = gone(Some(&second), &[1, 2], now);
        assert_eq!(moved.attempts, 1, "a helper joined: start over");
    }

    /// The record of a start on `pids` whose processes were gone.
    fn gone(previous: Option<&FailedStart>, pids: &[u32], now: Instant) -> FailedStart {
        record_failure(previous, target(pids), &TapError::ProcessesGone, now)
    }

    #[test]
    fn only_a_failure_no_retry_can_help_waits_for_a_new_target() {
        let now = Instant::now();
        let much_later = now + RETRY_MAX * 1000;
        let (step, status) = ("create the tap", 1);
        for (error, retried) in [
            (TapError::ProcessesGone, true),
            (TapError::NoOutputDevice, true),
            (TapError::Failed { step, status }, true),
            (TapError::Refused { step, status }, true),
            (TapError::NoAudioThread, false),
        ] {
            let failure = record_failure(None, target(&[1]), &error, now);
            assert_eq!(failure.retry_at.is_some(), retried, "{error:?}");
            let wake = next_retry([&failure], much_later);
            assert_eq!(wake, retried.then_some(Duration::ZERO), "{error:?}");
            let failed = BTreeMap::from([("a".to_string(), failure)]);
            let waits = !waiting_targets(&failed, much_later).is_empty();
            assert_eq!(waits, !retried, "{error:?}");
        }
        let lost = record_failure(None, target(&[1]), &TapError::NoAudioThread, now);
        assert_eq!(lost.next_try(), "not trying again");
        let healing = gone(None, &[2], now);
        let next = next_retry([&lost, &healing], now);
        assert_eq!(next, Some(RETRY_FIRST), "the other one still wakes");
    }

    #[test]
    fn a_failed_meter_waits_until_its_retry_time_then_is_tried_again() {
        let now = Instant::now();
        let failed = BTreeMap::from([("a".to_string(), gone(None, &[1], now))]);
        let apps = playing(&[("a", &[1])]);
        let none = BTreeMap::new();
        let early = waiting_targets(&failed, now + Duration::from_millis(999));
        assert!(plan_meters(&apps, NONE, &none, &early, true, Some("speakers")).is_empty());
        let due = waiting_targets(&failed, now + RETRY_FIRST);
        assert!(due.is_empty(), "due exactly at its time");
        assert_eq!(
            plan_meters(&apps, NONE, &none, &due, true, Some("speakers")),
            [create("a", &[1])]
        );
    }

    /// Meter failures on `[1]` for "a" and "b" recorded at `now`, kept as
    /// `Controller::reconcile_meters` keeps them afterwards.
    fn kept_meters(
        playing: &BTreeMap<String, Vec<Pid>>,
        volume_taps: &BTreeSet<String>,
        metering: bool,
        now: Instant,
    ) -> BTreeMap<String, FailedStart> {
        let mut failed = ["a", "b"]
            .map(|app| (app.to_string(), gone(None, &[1], now)))
            .into();
        let wanted = wanted_meters(playing, volume_taps, metering, Some("speakers"));
        keep_wanted(&mut failed, |app| wanted.get(app));
        failed
    }

    #[test]
    fn a_failed_meter_of_an_app_that_went_quiet_is_dropped_and_wakes_nothing() {
        let now = Instant::now();
        let left = kept_meters(&playing(&[("a", &[1])]), NONE, true, now);
        assert_eq!(left.keys().collect::<Vec<_>>(), ["a"], "b stopped playing");
        let none = kept_meters(&BTreeMap::new(), NONE, true, now);
        assert_eq!(next_retry(none.values(), now + RETRY_MAX), None);
    }

    #[test]
    fn failed_meters_go_when_the_mixer_closes_or_a_volume_tap_takes_over() {
        let now = Instant::now();
        let both = playing(&[("a", &[1]), ("b", &[1])]);
        assert!(kept_meters(&both, NONE, false, now).is_empty(), "closed");
        let volume = BTreeSet::from(["a".to_string()]);
        let left = kept_meters(&both, &volume, true, now);
        assert_eq!(left.keys().collect::<Vec<_>>(), ["b"]);
        let moved = playing(&[("a", &[1, 2]), ("b", &[1])]);
        let left = kept_meters(&moved, NONE, true, now);
        assert_eq!(
            left.keys().collect::<Vec<_>>(),
            ["b"],
            "a new target is planned at once, not waited for"
        );
    }

    #[test]
    fn a_still_wanted_failed_meter_stays_until_its_retry_time() {
        let now = Instant::now();
        let both = playing(&[("a", &[1]), ("b", &[1])]);
        let left = kept_meters(&both, NONE, true, now);
        assert_eq!(left.len(), 2);
        assert_eq!(next_retry(left.values(), now), Some(RETRY_FIRST));
        let due = waiting_targets(&left, now + RETRY_FIRST);
        assert_eq!(
            plan_meters(&both, NONE, &BTreeMap::new(), &due, true, Some("speakers")),
            [create("a", &[1]), create("b", &[1])]
        );
    }

    #[test]
    fn the_next_retry_is_the_earliest_and_zero_once_due() {
        let now = Instant::now();
        assert_eq!(next_retry([], now), None, "nothing to retry: no wake-up");
        let first = gone(None, &[1], now);
        let third = gone(Some(&gone(Some(&first), &[1], now)), &[1], now);
        assert_eq!(next_retry([&third], now), Some(Duration::from_secs(4)));
        assert_eq!(next_retry([&third, &first], now), Some(RETRY_FIRST));
        let almost = now + RETRY_FIRST - Duration::from_millis(1);
        assert_eq!(next_retry([&first], almost), Some(Duration::from_millis(1)));
        assert_eq!(
            next_retry([&first], now + RETRY_FIRST),
            Some(Duration::ZERO)
        );
        assert_eq!(
            next_retry([&first], now + RETRY_MAX),
            Some(Duration::ZERO),
            "overdue"
        );
    }

    #[test]
    fn lease_runs_until_its_end_but_not_at_it() {
        let now = Instant::now();
        assert!(lease_active(Some(now + METER_LEASE), now));
        assert!(lease_active(Some(now + Duration::from_millis(1)), now));
        assert!(!lease_active(Some(now), now), "ends exactly at its time");
        assert!(!lease_active(Some(now), now + Duration::from_secs(5)));
        assert!(!lease_active(None, now), "never asked");
    }

    #[test]
    fn display_level_follows_decibels_between_the_floor_and_full_scale() {
        assert_eq!(display_level(0.0), 0.0);
        assert_eq!(display_level(-1.0), 0.0);
        assert_eq!(display_level(f32::NAN), 0.0);
        assert_eq!(display_level(1.0), 1.0);
        assert_eq!(display_level(2.0), 1.0, "a boosted peak is clamped");
        assert!(
            (display_level(10f32.powf(-25.0 / 20.0)) - 0.5).abs() < 1e-4,
            "-25 dB is half"
        );
        assert_eq!(display_level(10f32.powf(-50.0 / 20.0)), 0.0, "at the floor");
        assert_eq!(display_level(0.001), 0.0, "below the floor (-60 dB)");
    }

    #[test]
    fn smoothing_attacks_at_once_and_releases_slowly() {
        let step = Duration::from_millis(100);
        assert_eq!(smooth(0.0, 1.0, step), 1.0, "attack is instant");
        let after_one = smooth(1.0, 0.0, step);
        assert!((after_one - 0.85).abs() < 1e-5, "{after_one}");
        assert_eq!(smooth(0.1, 0.0, step), 0.0, "never below the target");
        assert_eq!(smooth(0.5, 0.0, Duration::ZERO), 0.5, "no time, no fall");
        let quieter = display_level(10f32.powf(-25.0 / 20.0));
        assert_eq!(
            smooth(0.9, 10f32.powf(-25.0 / 20.0), Duration::from_secs(1)),
            quieter
        );
    }

    #[test]
    fn silence_reaches_zero_within_a_second_from_full() {
        let mut level = 1.0;
        for _ in 0..6 {
            level = smooth(level, 0.0, Duration::from_millis(100));
        }
        assert!(level > 0.0, "still falling after 0.6 s: {level}");
        level = smooth(level, 0.0, Duration::from_millis(100));
        assert_eq!(level, 0.0, "silent after 0.7 s");
    }

    #[test]
    fn a_refused_microphone_starts_again_only_once_its_permission_reads_allowed() {
        use AudioSide::*;
        let denied: Result<(), TapError> = Err(TapError::NoMicrophoneAccess);
        let levels: BTreeMap<_, DeviceLevel<()>> = [
            (Output, ("spk".to_string(), Ok(()))),
            (Input, ("mic".to_string(), denied)),
        ]
        .into();
        assert_eq!(
            plan_device_levels(ALL, Some("spk"), Some("mic"), &levels, false),
            [],
            "still blocked: not tried again"
        );
        assert_eq!(
            plan_device_levels(ALL, Some("spk"), Some("mic"), &levels, true),
            [start(Input, "mic")],
            "allowed in the settings"
        );
        let hidden = LevelWants {
            shown: false,
            ..ALL
        };
        assert!(
            !plan_device_levels(hidden, Some("spk"), Some("mic"), &levels, true)
                .contains(&start(Input, "mic")),
            "the panel is hidden"
        );
        let failed: BTreeMap<_, DeviceLevel<()>> =
            [(Output, ("spk".to_string(), Err(TapError::NoOutputDevice)))].into();
        assert!(
            !plan_device_levels(ALL, Some("spk"), Some("mic"), &failed, true)
                .contains(&start(Output, "spk")),
            "another failure is not a permission"
        );
    }

    #[test]
    fn a_microphone_that_failed_while_blocked_is_said_as_no_access() {
        use AudioSide::*;
        const BLOCKED: Permission = Permission::Missing { can_request: false };
        let failed = TapError::Failed {
            step: "start the input device",
            status: 5,
        };
        assert_eq!(
            level_reason(Input, failed.clone(), BLOCKED),
            TapError::NoMicrophoneAccess
        );
        assert_eq!(
            level_reason(Input, TapError::NoAudioThread, BLOCKED),
            TapError::NoMicrophoneAccess
        );
        for allowed in [
            Permission::NotNeeded,
            Permission::Granted,
            Permission::Missing { can_request: true },
        ] {
            assert_eq!(level_reason(Input, failed.clone(), allowed), failed);
        }
        assert_eq!(
            level_reason(Output, failed.clone(), BLOCKED),
            failed,
            "speakers"
        );
        assert_eq!(
            level_reason(Input, TapError::MicrophoneAccessPending, BLOCKED),
            TapError::MicrophoneAccessPending
        );
    }
}
