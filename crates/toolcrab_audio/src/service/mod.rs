//! The audio service: keeps the list of apps that use audio and the volume taps for the apps
//! whose volume was changed. No UI; must not import gpui.
//!
//! Threads: the platform's watcher thread reports audio changes; a controller thread of ours
//! owns the taps and creates, rebuilds and removes them (that talks to the audio server, so it
//! never runs on the main thread). Commands run on the main thread: they change the settings
//! and the gains (atomics) directly and ask the controller for the rest through a channel.

mod apps;
mod balance;
mod debounce;
mod duck;
mod master;
mod meters;
mod players;
pub mod points;
mod presets;
pub mod spectrum;
mod store;
mod system;
mod volume;

#[cfg(test)]
pub(crate) use apps::tests as test_support;

pub use apps::{AppRow, OwnerLookup, clean_name, group};
pub use balance::{
    BALANCE_SNAP, MAX_BALANCE, balance_from_platform, balance_to_platform, snap_balance,
};
pub use debounce::Debounce;
pub use duck::{Duck, FALL, RISE, Ramp, duckable, ducked_gain};
use master::{Master, Ticket};
pub use meters::{
    ANSWER_POLL, DeviceLevel, FailedStart, LevelAction, LevelWants, METER_LEASE, MeterAction,
    awaiting_answer, display_level, keep_wanted, lease_active, level_reason, next_retry,
    plan_device_levels, plan_levels, plan_meters, record_failure, retry_delay, smooth,
    waiting_targets, wanted_meters,
};
pub use players::{Playback, PlayerFacts, Players, SystemPlayers, assign, status_after};
pub use points::{EqPoint, EqPoints};
pub use presets::{MAX_NAME_CHARS, MAX_PRESETS, Preset, PresetError, Presets, SavedCurve, SavedEq};
pub use store::VolumeStore;
pub use system::{SystemOutput, VOLUME_NOTICE, volume_notice};
use volume::shown_output;
pub use volume::{
    Action, Change, Denial, EqChoice, EqSetting, LINGER_HOLD, Level, Lost, MAX_VOLUME,
    NEVER_CONTROLLED, Remedy, ReplayProblem, Route, Setting, TapTarget, Wanted, active_routes,
    band_db, bundle_denial, can_heal, denial, device_percent, gain_of_percent, max_volume,
    mute_at_zero, plan, remedy, resolve, resolve_device, wanted_taps,
};
use volume::{linger, linger_end, plays_elsewhere, route_connected, track_quiet};

use crate::commands::{require_equalizer, require_master};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use toolcrab_core::notice::Notifier;
use toolcrab_platform::equalizer::BANDS;
use toolcrab_platform::{
    AppId, AudioSide, AudioSnapshot, AudioSource, AudioWatch, Capabilities, Capability,
    ControlState, DefaultDevice, OutputDevice, Pid, TapCounters, TapError, TapGain, TapLevels,
    TapMeter, Transport, VolumeTap,
};

/// Samples older than this are not shown: the app stopped or its tap went away.
pub const SAMPLES_MAX_AGE: Duration = Duration::from_millis(200);

/// The least time between two log lines of one tap's counters.
const COUNTERS_LOG_EVERY: Duration = Duration::from_secs(5);

/// Called after the app list or a volume changed, on whichever thread changed it.
pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// How long output stays "audible" after the last loud buffer.
pub const AUDIBLE_HOLD: Duration = Duration::from_millis(1500);

/// How long a command waits for a new tap to start before it answers.
const TAP_START_WAIT: Duration = Duration::from_secs(3);

/// How long a command that starts no tap waits for the new plan before it answers. Short:
/// commands run on the UI thread.
const SETTLE_WAIT: Duration = Duration::from_millis(250);

/// How often an open mixer has the players read again, so a pause in the app's own window
/// shows on its button.
pub const PLAYERS_REFRESH: Duration = Duration::from_secs(2);

/// How long after the last change (a dragged slider) the volumes file is written.
const SAVE_DELAY: Duration = Duration::from_millis(500);

/// How often the gains are written while the ducking ramp moves.
const DUCK_STEP: Duration = Duration::from_millis(20);

/// How often the controller looks for a volume tap whose input starved
/// ([`TapMeter::take_starved_run`]) while there are any.
const STARVED_POLL: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(5)
};

/// The least time between two rebuilds of one app's starved tap.
const STARVED_REBUILD_EVERY: Duration = Duration::from_secs(60);

/// How a change is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    /// Return at once; the volumes file is written a moment later. For the UI.
    Async,
    /// Save now and, where the method says so, wait a limited time for the controller. For the CLI.
    /// An answer shows the plan after the change at most, not a failure found while it plays (a
    /// boost on Windows starts later); [`Shared::apps`] shows it then.
    Wait,
}

/// One app as the UI and the commands see it.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioApp {
    pub name: String,
    pub app_id: Option<AppId>,
    pub pid: Pid,
    /// An output stream is running; it may be silent.
    pub playing: bool,
    /// Measured sound in the last 1.5 s; known for apps with a volume tap, and for apps with
    /// an open stream while the meters' lease is held (`None` otherwise).
    pub audible: Option<bool>,
    pub volume: u16,
    pub muted: bool,
    /// -100 (full left) to 100 (full right); 0 is the centre.
    pub balance: i32,
    /// The equalizer that plays: the app's own, or the master's while it follows.
    pub equalizer: EqChoice,
    /// The app's own equalizer (`None`: it follows the master); the flat preset where none
    /// plays (no app equalizer here, or a denied app).
    pub equalizer_own: Option<EqChoice>,
    /// The curve that plays now in whole dB per band ([`toolcrab_platform::equalizer::BAND_HZ`]
    /// order): the preset's gains rounded, or the custom curve; the master's while the app follows.
    /// All 0 while points play.
    pub equalizer_bands: [i8; BANDS],
    /// The points that play now ([`EqChoice::Points`]), the master's while the app follows; none
    /// while a preset or the custom curve plays.
    pub equalizer_points: EqPoints,
    pub controllable: bool,
    /// Why the app is never controlled (`None`: it is controllable).
    pub denial: Option<Denial>,
    /// Why the app cannot be controlled, why its tap failed, or why a part of its setting is
    /// not heard.
    pub reason: Option<String>,
    /// The last tap failure of this app, if any.
    pub tap_error: Option<TapError>,
    /// Why its equalizer or its volume above 100 % is not heard (`None`: it is, or the app needs
    /// neither, see [`Setting::needs_replay`]).
    pub boost_problem: Option<ReplayProblem>,
    pub has_owner: bool,
    /// The app follows the master equalizer, which plays, but its sound is left untouched: only
    /// the master would need its tap, and the app plays to a device of its own or there is no
    /// output device. The equalizer fields still hold the master's curve, from which a change
    /// of the app's own starts.
    pub master_left_out: bool,
    /// The device chosen for this app (`None`: the system default).
    pub output: Option<AppOutput>,
    /// The app's own media player (`None`: none found, or not offered here).
    pub playback: Option<Playback>,
}

impl AudioApp {
    /// The text form of `app_id` (see [`AppRow::key`]).
    pub fn key(&self) -> Option<String> {
        self.app_id.as_ref().map(AppId::to_string)
    }

    /// Why no equalizer shapes its sound now, whatever is chosen; `None`: the chosen one does.
    /// A lost boost alone blocks nothing.
    pub fn equalizer_block(&self) -> Option<EqualizerBlock> {
        let lost = self
            .boost_problem
            .is_some_and(|problem| problem.lost == Lost::Equalizer);
        if !self.controllable {
            Some(EqualizerBlock::Denied)
        } else if self.tap_error.is_some() || lost {
            Some(EqualizerBlock::Failed)
        } else {
            (self.equalizer_own.is_none() && self.master_left_out)
                .then_some(EqualizerBlock::LeftOut)
        }
    }

    /// The app follows the master equalizer, but the master does not reach its sound.
    pub fn follows_in_vain(&self) -> bool {
        self.equalizer_own.is_none() && self.equalizer_block().is_some()
    }
}

/// Why no equalizer shapes an app's sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqualizerBlock {
    /// The app cannot be controlled ([`AudioApp::denial`]).
    Denied,
    /// Its tap failed or its equalizer is lost ([`AudioApp::reason`]).
    Failed,
    /// It follows a master that leaves it out ([`AudioApp::master_left_out`]).
    LeftOut,
}

/// An app's chosen output device as the mixer shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppOutput {
    pub uid: String,
    pub name: String,
    /// The device is there now (else the app plays on the system default).
    pub connected: bool,
}

/// The kind of the "output changed" notice.
pub const OUTPUT_NOTICE: &str = "audio.output";

/// The notice for a new default output device.
pub fn output_notice(device: &OutputDevice) -> toolcrab_core::notice::Notice {
    use toolcrab_core::notice::{Glyph, Notice};
    let glyph = match device.transport {
        Transport::Headphones => Glyph::Headphones,
        Transport::Bluetooth => Glyph::Bluetooth,
        Transport::Display => Glyph::Display,
        _ => Glyph::Speaker,
    };
    Notice::new(OUTPUT_NOTICE, glyph, device.name.clone()).island_switch(NOTIFY_SWITCH)
}

/// The log line for a change of `side`'s default device from `previous` to `now` (uids), by
/// the new device's kind only (a device's name often names its owner); `None` without a change
/// or before the first read.
pub fn default_change_line(
    side: AudioSide,
    previous: Option<&str>,
    now: Option<&str>,
    devices: &[OutputDevice],
) -> Option<String> {
    if previous.is_none() || previous == now {
        return None;
    }
    let side = side_name(side);
    let kind = match now {
        None => "none".to_string(),
        Some(uid) => devices
            .iter()
            .find(|device| device.uid == uid)
            .map_or("unknown".to_string(), |device| {
                format!("{:?}", device.transport)
            }),
    };
    Some(format!("default {side} device changed ({kind})"))
}

/// The log line for a `failure` to find the default device of `side` (`None`: the system
/// answered); once while the same failure goes on. `last` keeps the failure of each side.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
fn lookup_failure_line(
    last: &mut BTreeMap<AudioSide, TapError>,
    side: AudioSide,
    failure: Option<&TapError>,
) -> Option<String> {
    let Some(error) = failure else {
        last.remove(&side);
        return None;
    };
    let logged = last.insert(side, error.clone());
    (logged.as_ref() != Some(error)).then(|| error.to_string())
}

/// How often a default device whose lookup failed is looked up again before the service waits for
/// the system to report a change.
const LOOKUP_TRIES: u32 = 8;

/// When the default device of each side is looked up again, for the sides whose last lookup failed.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
#[derive(Debug, Default)]
struct LookupRetries(BTreeMap<AudioSide, LookupRetry>);

#[derive(Debug, Default)]
struct LookupRetry {
    /// The tries since the system last answered (at most [`LOOKUP_TRIES`]).
    tries: u32,
    /// `None`: no further try.
    at: Option<Instant>,
}

impl LookupRetries {
    /// Takes what a snapshot at `now` says of `side`: the `failure` of its lookup, or `None` when
    /// the system answered. The tries go on when the failure becomes another one.
    fn saw(&mut self, side: AudioSide, failure: Option<&TapError>, now: Instant) {
        let Some(error) = failure else {
            self.0.remove(&side);
            return;
        };
        let retry = self.0.entry(side).or_default();
        if !can_heal(error) {
            retry.at = None;
        } else if retry.at.is_none() {
            retry.plan(now);
        }
    }

    /// How long until the next try (zero when it is due); `None` without one.
    fn wait(&self, now: Instant) -> Option<Duration> {
        self.0
            .values()
            .filter_map(|retry| Some(retry.at?.saturating_duration_since(now)))
            .min()
    }

    /// True when a try is due at `now`; it then counts as made.
    fn take_due(&mut self, now: Instant) -> bool {
        let mut due = false;
        for retry in self.0.values_mut() {
            if retry.at.is_some_and(|at| at <= now) {
                due = true;
                retry.tries += 1;
                retry.plan(now);
            }
        }
        due
    }
}

impl LookupRetry {
    fn plan(&mut self, now: Instant) {
        self.at = (self.tries < LOOKUP_TRIES).then(|| now + retry_delay(self.tries + 1));
    }
}

/// The names of the two controls in [`unread_control`].
const MUTE_CONTROL: &str = "mute";
const VOLUME_CONTROL: &str = "volume";

/// By side and control: the default device (`None`: not known) and why its control was not read.
type FailedControls = BTreeMap<(AudioSide, &'static str), (Option<String>, TapError)>;

/// The log line for a `failure` to read a control of `device`, the default one of its side
/// (`None`: the system answered); once while the same device fails in the same way. `None` too
/// when the control only repeats the failure of the device, which [`lookup_failure_line`] logs.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
fn control_failure_line(
    last: &mut FailedControls,
    key: (AudioSide, &'static str),
    device: &DefaultDevice,
    failure: Option<&TapError>,
) -> Option<String> {
    let Some(error) = failure.filter(|error| device.failure() != Some(*error)) else {
        last.remove(&key);
        return None;
    };
    let failed = (device.uid().map(str::to_string), error.clone());
    let logged = last.insert(key, failed.clone());
    (logged != Some(failed)).then(|| unread_control(key.0, key.1, error))
}

/// In English, for the log and for agents: `control` of the default device of `side` could not
/// be read.
fn unread_control(side: AudioSide, control: &str, error: &TapError) -> String {
    format!("cannot read the {} {control}: {error}", side_name(side))
}

/// `side` in the English texts of the log and of the commands.
fn side_name(side: AudioSide) -> &'static str {
    match side {
        AudioSide::Output => "output",
        AudioSide::Input => "input",
    }
}

/// `setting` at 100 %, unmuted and centred, with its equalizer kept.
pub(crate) fn volume_reset(setting: Setting) -> Setting {
    Setting {
        equalizer: setting.equalizer,
        equalizer_custom: setting.equalizer_custom,
        equalizer_points: setting.equalizer_points,
        ..Setting::default()
    }
}

/// The log line for `app`'s tap `counters` when they grew since `last` (the counters at the last
/// line and when it was written) and [`COUNTERS_LOG_EVERY`] passed since; it then becomes `last`.
/// Counters below `last` belong to a new tap and count from 0.
fn counters_line(
    app: &str,
    last: &mut (TapCounters, Option<Instant>),
    counters: TapCounters,
    now: Instant,
) -> Option<String> {
    if last
        .1
        .is_some_and(|at| now.saturating_duration_since(at) < COUNTERS_LOG_EVERY)
    {
        return None;
    }
    let before = last.0;
    let before = if counters.hot < before.hot
        || counters.limited < before.limited
        || counters.gaps < before.gaps
        || counters.short < before.short
        || counters.starved < before.starved
    {
        TapCounters::default()
    } else {
        before
    };
    if counters == before {
        last.0 = before;
        return None;
    }
    *last = (counters, Some(now));
    Some(format!(
        "tap: {app}: {} hot buffers, {} limited buffers, {} IO gaps, {} short cycles, {} starved \
         buffers since the last line",
        counters.hot - before.hot,
        counters.limited - before.limited,
        counters.gaps - before.gaps,
        counters.short - before.short,
        counters.starved - before.starved
    ))
}

#[cfg(test)]
mod counters_line_tests {
    use super::*;

    fn counters(hot: u64, limited: u64, gaps: u64) -> TapCounters {
        TapCounters {
            hot,
            limited,
            gaps,
            short: gaps * 2,
            starved: hot * 10,
        }
    }

    #[test]
    fn a_line_only_when_a_counter_grew_and_at_most_every_5_s() {
        let start = Instant::now();
        let mut last = (TapCounters::default(), None);
        assert_eq!(
            counters_line("app", &mut last, counters(0, 0, 0), start),
            None
        );
        assert_eq!(
            counters_line("app", &mut last, counters(3, 2, 1), start).as_deref(),
            Some(
                "tap: app: 3 hot buffers, 2 limited buffers, 1 IO gaps, 2 short cycles, 30 \
                 starved buffers since the last line"
            )
        );
        let soon = start + COUNTERS_LOG_EVERY - Duration::from_millis(1);
        assert_eq!(
            counters_line("app", &mut last, counters(9, 9, 9), soon),
            None
        );
        let later = start + COUNTERS_LOG_EVERY;
        assert_eq!(
            counters_line("app", &mut last, counters(3, 2, 1), later),
            None
        );
        assert_eq!(
            counters_line("app", &mut last, counters(3, 2, 4), later).as_deref(),
            Some(
                "tap: app: 0 hot buffers, 0 limited buffers, 3 IO gaps, 6 short cycles, 0 \
                 starved buffers since the last line"
            )
        );
        let next = later + COUNTERS_LOG_EVERY;
        assert_eq!(
            counters_line("app", &mut last, counters(0, 1, 0), next).as_deref(),
            Some(
                "tap: app: 0 hot buffers, 1 limited buffers, 0 IO gaps, 0 short cycles, 0 \
                 starved buffers since the last line"
            ),
            "a new tap counts from 0"
        );
    }
}

#[cfg(test)]
mod default_change_tests {
    use super::*;

    fn device(uid: &str, transport: Transport) -> OutputDevice {
        OutputDevice {
            uid: uid.into(),
            name: "Alice's AirPods".into(),
            transport,
        }
    }

    #[test]
    fn a_default_change_names_the_kind_never_the_device() {
        let devices = [
            device("a", Transport::BuiltInSpeakers),
            device("b", Transport::Bluetooth),
        ];
        let line = |previous, now| default_change_line(AudioSide::Output, previous, now, &devices);
        assert_eq!(
            line(Some("a"), Some("b")).as_deref(),
            Some("default output device changed (Bluetooth)")
        );
        assert_eq!(line(Some("a"), Some("a")), None, "no change");
        assert_eq!(line(None, Some("b")), None, "the first read");
        assert_eq!(
            line(Some("a"), None).as_deref(),
            Some("default output device changed (none)")
        );
        assert_eq!(
            line(Some("a"), Some("gone")).as_deref(),
            Some("default output device changed (unknown)")
        );
        let input = default_change_line(AudioSide::Input, Some("b"), Some("a"), &devices).unwrap();
        assert_eq!(input, "default input device changed (BuiltInSpeakers)");
        assert!(!input.contains("Alice"));
    }

    #[test]
    fn a_failed_device_lookup_is_logged_once_until_it_changes() {
        use AudioSide::{Input, Output};
        let failed = |status| TapError::Failed {
            step: "find the default output device",
            status,
        };
        let (first, other) = (failed(-1), failed(2));
        let mut last = BTreeMap::new();
        let mut line = |side, failure| lookup_failure_line(&mut last, side, failure);
        assert_eq!(line(Output, None), None, "the system answered");
        assert_eq!(
            line(Output, Some(&first)).as_deref(),
            Some("the audio system could not find the default output device (error 0xffffffff)")
        );
        assert_eq!(line(Output, Some(&first)), None, "the same failure");
        assert_eq!(line(Input, None), None);
        assert_eq!(line(Output, Some(&first)), None, "the other side answered");
        assert!(line(Input, Some(&first)).is_some(), "each side has its own");
        assert!(line(Output, Some(&other)).is_some(), "another code");
        assert_eq!(line(Output, None), None);
        assert!(line(Output, Some(&other)).is_some(), "it failed again");
    }

    /// The failure of a lookup that can go away by itself.
    fn unanswered(status: i32) -> TapError {
        let step = "find the default output device";
        TapError::Failed { step, status }
    }

    #[test]
    fn a_failed_lookup_is_tried_again_after_growing_waits_and_only_so_often() {
        use AudioSide::Output;
        let millis = Duration::from_millis;
        let failed = unanswered(-50);
        let mut now = Instant::now();
        let mut retries = LookupRetries::default();
        assert_eq!(retries.wait(now), None);
        assert!(!retries.take_due(now), "nothing failed");
        retries.saw(Output, Some(&failed), now);
        let mut waits = Vec::new();
        while let Some(wait) = retries.wait(now) {
            assert!(waits.len() < 100, "the tries never end");
            waits.push(wait.as_secs());
            assert!(!retries.take_due(now + wait - millis(1)), "too early");
            now += wait;
            assert_eq!(retries.wait(now), Some(Duration::ZERO));
            assert!(retries.take_due(now));
            assert!(!retries.take_due(now), "one try each time");
            let next = retries.wait(now);
            retries.saw(Output, Some(&failed), now + millis(5));
            assert_eq!(retries.wait(now), next, "an answer moves no planned try");
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(waits.len(), LOOKUP_TRIES as usize);

        retries.saw(Output, Some(&unanswered(7)), now);
        assert_eq!(retries.wait(now), None, "another failure starts no new run");
        retries.saw(Output, None, now);
        assert_eq!(retries.wait(now), None, "the system answered");
        retries.saw(Output, Some(&failed), now);
        assert_eq!(retries.wait(now), Some(millis(1000)), "it failed again");
    }

    #[test]
    fn only_a_lookup_that_waiting_can_cure_is_tried_again() {
        use AudioSide::Output;
        let now = Instant::now();
        let step = "find the default output device";
        for (error, again) in [
            (unanswered(-50), true),
            (TapError::NoOutputDevice, true),
            (TapError::NoAudioThread, false),
            (TapError::NoMicrophoneAccess, false),
            (TapError::Refused { step, status: 1 }, false),
        ] {
            let mut retries = LookupRetries::default();
            retries.saw(Output, Some(&error), now);
            assert_eq!(retries.wait(now).is_some(), again, "{error:?}");
            let much_later = now + Duration::from_secs(3600);
            assert_eq!(retries.take_due(much_later), again, "{error:?}");
        }
        let mut retries = LookupRetries::default();
        retries.saw(Output, Some(&unanswered(-50)), now);
        retries.saw(Output, Some(&TapError::NoAudioThread), now);
        assert_eq!(retries.wait(now), None, "it became one that stays");
        retries.saw(Output, Some(&unanswered(-50)), now);
        assert!(retries.wait(now).is_some(), "it can heal again");
    }

    #[test]
    fn each_side_has_its_own_tries() {
        use AudioSide::{Input, Output};
        let failed = unanswered(-50);
        let secs = Duration::from_secs;
        let start = Instant::now();
        let mut retries = LookupRetries::default();
        retries.saw(Output, Some(&failed), start);
        assert!(retries.take_due(start + secs(1)));
        retries.saw(Input, Some(&failed), start + secs(1));
        assert_eq!(retries.wait(start + secs(1)), Some(secs(1)), "the input");
        assert!(retries.take_due(start + secs(2)));
        assert_eq!(retries.wait(start + secs(2)), Some(secs(1)), "the output");
        retries.saw(Output, None, start + secs(2));
        assert_eq!(retries.wait(start + secs(2)), Some(secs(2)), "the input");
        retries.saw(Input, None, start + secs(2));
        assert_eq!(retries.wait(start + secs(2)), None);
    }

    #[test]
    fn a_failed_control_lookup_is_logged_once_per_device_and_side() {
        use AudioSide::{Input, Output};
        let failed = |status| TapError::Failed {
            step: "look up the device's mute control",
            status,
        };
        let (first, other) = (failed(-1), failed(2));
        let on = |uid: &str| DefaultDevice::Present(uid.into());
        let (desk, speakers) = (on("desk"), on("speakers"));
        let mut last = BTreeMap::new();
        let mut line = |side, control, device: &DefaultDevice, failure| {
            control_failure_line(&mut last, (side, control), device, failure)
        };
        assert_eq!(line(Output, MUTE_CONTROL, &desk, None), None);
        assert_eq!(
            line(Output, MUTE_CONTROL, &desk, Some(&first)).as_deref(),
            Some(
                "cannot read the output mute: the audio system could not look up the device's \
                 mute control (error 0xffffffff)"
            )
        );
        assert_eq!(line(Output, MUTE_CONTROL, &desk, Some(&first)), None);
        let volume = line(Output, VOLUME_CONTROL, &desk, Some(&first)).unwrap();
        assert!(volume.starts_with("cannot read the output volume: "));
        let input = line(Input, MUTE_CONTROL, &desk, Some(&first)).unwrap();
        assert!(input.starts_with("cannot read the input mute: "));
        assert_eq!(line(Input, MUTE_CONTROL, &desk, None), None);
        assert_eq!(
            line(Output, MUTE_CONTROL, &desk, Some(&first)),
            None,
            "the other side answered"
        );
        let mut fails = |device: &DefaultDevice, failure| {
            line(Output, MUTE_CONTROL, device, Some(failure)).is_some()
        };
        assert!(fails(&desk, &other), "another code");
        assert!(fails(&speakers, &other), "another device");
        assert!(!fails(&speakers, &other));
        let lost = DefaultDevice::Failed(first.clone());
        assert!(!fails(&lost, &first), "the line of the device says it");
        assert!(fails(&lost, &other), "an error of its own");
        assert!(fails(&speakers, &other), "the device is known again");
        assert_eq!(line(Output, MUTE_CONTROL, &speakers, None), None);
        assert!(
            line(Output, MUTE_CONTROL, &speakers, Some(&other)).is_some(),
            "it failed again"
        );
    }
}

/// The `[island]` switch that gates the volume and output notices.
pub const NOTIFY_SWITCH: &str = "notify_volume";

enum Message {
    Update(Result<AudioSnapshot>),
    /// Re-plan the taps. `retry` forgets an earlier failure of those apps; `reply` gets the
    /// first failure among them.
    Reconcile {
        retry: Vec<String>,
        reply: Option<mpsc::Sender<Result<(), NotPlanned>>>,
    },
    /// Make `uid` the default output device; `reply` gets the outcome.
    SetOutput {
        uid: String,
        reply: Option<mpsc::Sender<Result<(), String>>>,
    },
    /// Read the output balance again (it is not watched).
    ReadBalance,
    /// Set the output balance (-100..=100); the [`OutputBalance::asked`] count of this set.
    SetBalance(i32, u64),
    /// Set the system output mute, already shown; `reply` gets the outcome, a failure once logged.
    SetMute {
        /// The microphone (default input) instead of the output.
        input: bool,
        muted: bool,
        /// Shown again when the change fails.
        previous: ControlState<bool>,
        /// The volume to bring back first (unmuting at 0); when it cannot be set, the mute stays.
        restore: Option<Restore>,
        reply: Option<mpsc::Sender<Result<(), String>>>,
    },
    /// Set the volume (0..=1) of the default device of a side.
    SetVolume(AudioSide, f32),
    /// Make `uid` the default input device.
    SetInput(String),
    /// Write the volumes file once changes have paused.
    SaveSoon,
    /// Lower other apps to this fraction of their own volume (`None`: bring them back).
    Duck(Option<f32>),
    /// Answers once everything queued before it is handled; changes nothing.
    Handled(mpsc::Sender<()>),
    /// Answers whether a [`Message::SaveSoon`] still waits for its write; changes nothing.
    #[cfg(test)]
    SaveDue(mpsc::Sender<bool>),
    /// Answers how long the controller waits before it acts without a message (`None`: never), the
    /// ducking's steps and the starved check aside; changes nothing.
    #[cfg(test)]
    NextWake(mpsc::Sender<Option<Duration>>),
    Stop,
}

/// Why an app's volume tap did not start, as shown on its row.
#[derive(Clone)]
struct StartError {
    error: TapError,
    /// A refusal put an earlier setting back since the user last changed the app: the error is
    /// the only sign of that, so only the user's next change or a tap that runs clears it.
    undid_change: bool,
}

/// Why a re-plan did not give an app its tap.
enum NotPlanned {
    /// The tap could not start; the log already says so.
    Tap(TapError),
    /// No tap was tried, or its answer did not come.
    Other(Refused),
}

impl From<NotPlanned> for Refused {
    fn from(why: NotPlanned) -> Self {
        match why {
            NotPlanned::Tap(error) => Refused::Logged(error.to_string()),
            NotPlanned::Other(why) => why,
        }
    }
}

/// Why a change of the sound was refused, and whether the log has it. A plain text becomes
/// [`Refused::Unlogged`].
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The system refused it, or its state could not be read; the log already says so.
    Logged(String),
    /// The system was not asked, or its answer did not come; nothing is logged.
    Unlogged(String),
}

impl Refused {
    /// The same refusal with its text changed by `text`.
    fn reworded(self, text: impl FnOnce(String) -> String) -> Self {
        match self {
            Refused::Logged(why) => Refused::Logged(text(why)),
            Refused::Unlogged(why) => Refused::Unlogged(text(why)),
        }
    }
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Refused::Unlogged(why)
    }
}

impl From<Refused> for String {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::Logged(why) | Refused::Unlogged(why) => why,
        }
    }
}

/// A volume an unmute brings back, and the `before_zero` entry it used up (put back when the
/// volume cannot be set).
struct Restore {
    volume: f32,
    used: Option<(DeviceKey, BeforeZero)>,
}

/// A side and its default device's UID.
type DeviceKey = (AudioSide, Option<String>);

/// A device's [`Level::before_zero`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BeforeZero {
    volume: u16,
    /// A snapshot has shown the device at 0 since; an earlier one above 0 may have been read
    /// before Toolcrab's own change to 0 landed.
    seen_at_zero: bool,
}

/// What this OS offers now, asked each time (a capability can be withdrawn while running).
pub type CapabilitySource = Arc<dyn Fn() -> Capabilities + Send + Sync>;

/// The output balance (-100..=100) as last read or set, and the sets asked for so far.
#[derive(Default)]
struct OutputBalance {
    /// `None`: the device has none, or not running.
    shown: Option<i32>,
    /// How many sets were asked for.
    asked: u64,
    /// The highest of them the controller has applied (or tried to).
    applied: u64,
}

/// Where a preset gets its curve from. An app or the master also plays the preset afterwards;
/// its own custom curve and points are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetSource<'a> {
    /// What this app (bundle id or name) plays, the master's curve while it follows.
    App(&'a str),
    /// What the master equalizer plays.
    Master,
    /// This curve, also a flat one; nothing starts to play the preset.
    Curve(SavedCurve),
}

/// Why a change of the presets was refused; the list of presets is as before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetChangeError {
    Preset(PresetError),
    /// The app or the master plays flat, so there is nothing to save.
    Flat,
    /// In plain English: no such app or one that cannot be controlled, no app equalizer here,
    /// or the master or per-app audio is off.
    Refused(String),
}

/// A preset that was saved, replaced or renamed: the list of presets has changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetSaved {
    pub preset: Preset,
    /// Set when the app or the master the curve came from does not play the preset (yet).
    pub source: Option<SourceNote>,
    /// False: the change could not be written to the file, so a restart may lose it. Always true
    /// with [`Apply::Async`], which writes later.
    pub written: bool,
}

/// A preset that was deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetDeleted {
    /// The preset with who played it.
    pub used: PresetUse,
    /// As [`PresetSaved::written`]: false, and the preset may be back after a restart.
    pub written: bool,
}

/// Why the app or the master a preset was saved from does not play it (yet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceNote {
    /// In plain English.
    pub why: String,
    /// The preset is its choice all the same and plays there once it can. False: it has another
    /// choice, usually its earlier one, because its tap was refused.
    pub in_use: bool,
}

/// The refusal for a preset that was deleted.
pub(crate) const PRESET_GONE: &str = "this equalizer preset does not exist any more";

/// Who was made to play a saved preset, but whose taps are not planned yet.
enum SourceChange {
    None,
    App {
        row: AppRow,
        key: String,
        needs_new_tap: bool,
    },
    Master(MasterChange),
}

/// A change of the master equalizer that is made, but whose taps are not planned yet.
struct MasterChange {
    setting: EqSetting,
    waiting: Option<Ticket>,
    followers: Vec<String>,
    needs_new_tap: bool,
}

impl From<PresetError> for PresetChangeError {
    fn from(error: PresetError) -> Self {
        Self::Preset(error)
    }
}

impl From<String> for PresetChangeError {
    fn from(why: String) -> Self {
        Self::Refused(why)
    }
}

/// A preset and who plays it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetUse {
    pub preset: Preset,
    /// The apps (id text) that chose it as their own, running or not.
    pub apps: Vec<String>,
    /// The master equalizer chose it, whether or not the master is on.
    pub master: bool,
}

/// What `eq` plays, to be saved as a preset.
fn curve_to_save(eq: EqSetting) -> Result<SavedCurve, PresetChangeError> {
    if eq.curve().is_flat() {
        Err(PresetChangeError::Flat)
    } else {
        Ok(SavedCurve::playing(eq))
    }
}

/// The state readers and commands share; lives as long as the feature.
#[derive(Default)]
pub struct Shared {
    rows: Mutex<Vec<AppRow>>,
    settings: Mutex<BTreeMap<String, Setting>>,
    meters: Mutex<BTreeMap<String, Arc<TapMeter>>>,
    /// The apps whose volume tap sends them to their chosen device: such a tap sets their
    /// volume also at the default setting, so it is never relative.
    routed_taps: Mutex<BTreeSet<String>>,
    /// Meters of the passive taps (level only, sound untouched), by bundle id.
    passive: Mutex<BTreeMap<String, Arc<TapMeter>>>,
    /// Until when the UI wants passive meters (see [`Shared::keep_metering`]).
    metering_until: Mutex<Option<Instant>>,
    /// Until when the sound panel is on screen (see [`Shared::keep_panel`]); the device levels
    /// follow it.
    panel_until: Mutex<Option<Instant>>,
    /// Until when the panel shows its strips (see [`Shared::keep_strips`]): the device levels run
    /// as with open device controls.
    strips_until: Mutex<Option<Instant>>,
    /// The user wants the microphone's level while the panel shows (off: never recorded).
    mic_listening: Mutex<bool>,
    /// The sound panel's device controls are open (closed: no device level runs unless the strips
    /// show).
    device_controls_open: Mutex<bool>,
    /// Call apps are controlled like any other (off: they are never tapped).
    call_apps_allowed: Mutex<bool>,
    /// The user allows a volume above 100 % where it needs the switch ([`max_volume`]).
    boost_allowed: Mutex<bool>,
    /// What this OS offers, as the service was started with (before it: this session's).
    capabilities: Mutex<Option<CapabilitySource>>,
    /// Meters of the running device levels, and the last shown level of each.
    device_meters: Mutex<BTreeMap<AudioSide, Arc<TapMeter>>>,
    device_levels: Mutex<BTreeMap<AudioSide, (f32, Instant)>>,
    /// [`AudioApp::master_left_out`] by app, as the controller last planned the taps.
    master_left_out: Mutex<BTreeSet<String>>,
    /// Why a wanted device level is not running (cleared when it starts or is no longer wanted).
    device_errors: Mutex<BTreeMap<AudioSide, TapError>>,
    /// The default devices' volumes (0..=1) from the last snapshot or the last change.
    volumes: Mutex<BTreeMap<AudioSide, ControlState<f32>>>,
    /// The default devices' volumes in dB from the last snapshot or the last change (only sides
    /// that have one).
    volume_dbs: Mutex<BTreeMap<AudioSide, f32>>,
    /// [`Level::before_zero`] of each device by side and UID; in memory only.
    before_zero: Mutex<BTreeMap<DeviceKey, BeforeZero>>,
    /// The device mute Toolcrab last asked for, by side.
    mute_sent: Mutex<BTreeMap<AudioSide, bool>>,
    /// The input devices and the default one, from the last snapshot.
    inputs: Mutex<Vec<OutputDevice>>,
    default_input: Mutex<Option<String>>,
    /// The system output mute from the last snapshot or the last change (`Absent` while stopped).
    output_muted: Mutex<ControlState<bool>>,
    /// The microphone mute from the last snapshot or the last change (`Absent` while stopped).
    input_muted: Mutex<ControlState<bool>>,
    output_balance: Mutex<OutputBalance>,
    /// The last shown level of each metered app and when it was computed.
    levels: Mutex<BTreeMap<String, (f32, Instant)>>,
    /// Each metered app's tap counters at its last log line, and when that was written.
    counters_logged: Mutex<BTreeMap<String, (TapCounters, Option<Instant>)>>,
    /// Made on the first [`Shared::spectra`] call.
    analyzer: Mutex<Option<spectrum::Analyzer>>,
    errors: Mutex<BTreeMap<String, StartError>>,
    /// Until when a refused volume tap is tried again each [`ANSWER_POLL`]
    /// ([`Shared::retry_refused_for`]).
    retry_refused_until: Mutex<Option<Instant>>,
    /// By app, the setting that last played, kept only while a changed one waits for its tap:
    /// restored if that tap fails, dropped once the tap runs or the setting needs none. Written
    /// with the settings lock held while the service runs. The master has no entry
    /// ([`Shared::set_master_equalizer`] puts its own back).
    previous: Mutex<BTreeMap<String, Setting>>,
    store: Mutex<Option<VolumeStore>>,
    /// The output device chosen per app (bundle id), as saved.
    routes: Mutex<BTreeMap<String, Route>>,
    /// The equalizer every app without its own plays while `master_on`, as saved.
    master_equalizer: Mutex<Master>,
    /// The user's own presets, as saved. Every [`EqChoice::Saved`] in `settings`, `previous` and
    /// `master_equalizer` is one of them, with its curve. Lock order: settings, routes, master,
    /// presets; nothing else is locked while this is held.
    presets: Mutex<Presets>,
    /// The user lets the master equalizer play ([`Shared::master_played`]).
    master_on: Mutex<bool>,
    /// The output devices and the default one, from the last snapshot.
    devices: Mutex<Vec<OutputDevice>>,
    default_output: Mutex<Option<String>>,
    /// What the last snapshot says of each side's default device (empty while stopped).
    default_devices: Mutex<BTreeMap<AudioSide, DefaultDevice>>,
    control: Mutex<Option<mpsc::Sender<Message>>>,
    on_change: Mutex<Option<OnChange>>,
    /// Where the volume notice goes.
    notifier: Mutex<Notifier>,
    /// The media players as last read (empty without the players thread).
    players: Mutex<Vec<PlayerFacts>>,
    players_control: Mutex<Option<mpsc::Sender<PlayerMessage>>>,
    /// When the mixer last had the players read (see [`Shared::refresh_players`]).
    players_asked: Mutex<Option<Instant>>,
    /// The ducking's factor over time (`None`: never ducked, as idle). The controller moves
    /// it; every gain write reads it.
    ramp: Mutex<Option<Ramp>>,
    /// When each tap made only for the ducking after its ramp began started (see
    /// [`Ramp::factor_joined`]), by app; dropped with the tap.
    duck_joined: Mutex<BTreeMap<String, Instant>>,
    #[cfg(test)]
    replans_queued: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    starved_checks: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    lone_rounds: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    player_reads_asked: std::sync::atomic::AtomicUsize,
}

enum PlayerMessage {
    Read,
    Command {
        player: String,
        command: toolcrab_platform::PlayerCommand,
    },
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    pub fn set_notifier(&self, notifier: Notifier) {
        *lock(&self.notifier) = notifier;
    }

    pub fn set_on_change(&self, on_change: OnChange) {
        *lock(&self.on_change) = Some(on_change);
    }

    fn notify(&self) {
        let on_change = lock(&self.on_change).clone();
        if let Some(on_change) = on_change {
            on_change();
        }
    }

    /// The raw rows (all apps, including daemons).
    pub fn rows(&self) -> Vec<AppRow> {
        lock(&self.rows).clone()
    }

    /// Every app with its volume state; empty while the service is stopped.
    pub fn apps(&self) -> Vec<AudioApp> {
        self.apps_of(self.rows())
    }

    #[cfg(test)]
    pub(crate) fn replace_rows(&self, rows: Vec<AppRow>) {
        *lock(&self.rows) = rows;
    }

    fn apps_of(&self, rows: Vec<AppRow>) -> Vec<AudioApp> {
        let settings = lock(&self.settings).clone();
        let mut meters = lock(&self.passive).clone();
        let taps = lock(&self.meters).clone();
        // A volume tap's meter wins; an app never has both for long.
        meters.extend(taps.clone());
        let errors = lock(&self.errors).clone();
        let master_left_out = lock(&self.master_left_out).clone();
        let routes = lock(&self.routes).clone();
        let devices = lock(&self.devices).clone();
        let players = lock(&self.players).clone();
        let playback = assign(&rows, &players);
        let now = Instant::now();
        let routed = self.offers(Capability::AppOutput);
        let master = self.master_played();
        rows.into_iter()
            .zip(playback)
            .map(|(row, player)| {
                let key = row.key().unwrap_or_default();
                let denial = self.denial(&row);
                let (own, setting) = match denial {
                    None => {
                        let own = self.as_here(settings.get(&key).copied().unwrap_or_default());
                        (own, own.resolved(master))
                    }
                    Some(_) => {
                        let untouched = Setting::default().with_equalizer(EqChoice::default());
                        (untouched, untouched)
                    }
                };
                let denied = denial.map(|denial| denial.to_string());
                let boost_problem = setting.needs_replay().and_then(|lost| {
                    let why = taps.get(&key)?.boost_problem()?;
                    Some(ReplayProblem { lost, why })
                });
                let output = shown_output(
                    routes.get(&key).filter(|_| denial.is_none() && routed),
                    taps.get(&key).and_then(|meter| meter.kept_device()),
                    &devices,
                );
                AudioApp {
                    output,
                    playback: player
                        .map(|index| Playback::new(&players[index].player, row.playing)),
                    audible: meters
                        .get(&key)
                        .map(|meter| meter.audible(now, AUDIBLE_HOLD)),
                    volume: setting.volume,
                    muted: setting.muted,
                    balance: setting.balance,
                    equalizer: setting.equalizer.unwrap_or_default(),
                    equalizer_own: own.equalizer,
                    equalizer_bands: setting.equalizer_bands(),
                    equalizer_points: setting.playing_points(),
                    controllable: denied.is_none(),
                    denial,
                    reason: denied
                        .or_else(|| errors.get(&key).map(|shown| shown.error.to_string()))
                        .or_else(|| boost_problem.map(|problem| problem.to_string())),
                    tap_error: errors.get(&key).map(|shown| shown.error.clone()),
                    boost_problem,
                    master_left_out: master_left_out.contains(&key),
                    name: row.name,
                    app_id: row.app_id,
                    pid: row.pid,
                    playing: row.playing,
                    has_owner: row.has_owner,
                }
            })
            .collect()
    }

    /// Has the players read again now (nothing without the players thread).
    fn ask_players(&self) {
        if let Some(control) = lock(&self.players_control).as_ref() {
            let _ = control.send(PlayerMessage::Read);
            #[cfg(test)]
            self.player_reads_asked
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// How many reads of the players have been asked for so far, done or not.
    #[cfg(test)]
    pub(crate) fn player_reads_asked(&self) -> usize {
        self.player_reads_asked
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Has the players read again when the last read was asked [`PLAYERS_REFRESH`] ago or more.
    pub fn refresh_players(&self) {
        let now = Instant::now();
        let mut asked = lock(&self.players_asked);
        if asked.is_some_and(|asked| now.duration_since(asked) < PLAYERS_REFRESH) {
            return;
        }
        *asked = Some(now);
        drop(asked);
        self.ask_players();
    }

    /// Plays or pauses the app's own player (`playback`), without waiting; the new state shows once
    /// the player took the command.
    pub fn toggle_playback(&self, playback: &Playback) -> Result<(), String> {
        let control = lock(&self.players_control).clone();
        let control = control.ok_or("media players are not available here")?;
        control
            .send(PlayerMessage::Command {
                player: playback.player.clone(),
                command: playback.command(),
            })
            .map_err(|_| "the media players thread has stopped".to_string())
    }

    /// The output devices now (empty while the service is stopped).
    pub fn outputs(&self) -> Vec<OutputDevice> {
        lock(&self.devices).clone()
    }

    /// The UID of the default output device.
    pub fn default_output(&self) -> Option<String> {
        lock(&self.default_output).clone()
    }

    /// The default device of `side` as the system last answered (`Missing` while stopped).
    pub fn answered_default(&self, side: AudioSide) -> DefaultDevice {
        let devices = lock(&self.default_devices);
        devices.get(&side).cloned().unwrap_or_default()
    }

    /// Makes `device` (a UID or a unique name) the default output; the new state arrives with the
    /// next update. With [`Apply::Wait`] the audio server's answer is the result.
    pub fn set_default_output(&self, device: &str, apply: Apply) -> Result<OutputDevice, Refused> {
        let unlogged = |why: &str| Err(Refused::Unlogged(why.into()));
        let devices = self.outputs();
        let device = resolve_device(&devices, device, AudioSide::Output)?.clone();
        let Some(control) = lock(&self.control).clone() else {
            return unlogged("per-app audio is not running");
        };
        let (reply, answer) = mpsc::channel();
        let reply = (apply == Apply::Wait).then_some(reply);
        let message = Message::SetOutput {
            uid: device.uid.clone(),
            reply,
        };
        if control.send(message).is_err() {
            return unlogged("per-app audio stopped");
        }
        if apply == Apply::Wait {
            match answer.recv_timeout(TAP_START_WAIT) {
                Ok(outcome) => outcome.map_err(Refused::Logged)?,
                Err(_) => return unlogged("the audio server did not answer within 3 seconds"),
            }
        }
        Ok(device)
    }

    /// Plays `app` (a running app's name or bundle id, or a bundle id) on `device` (a UID or a
    /// unique name of a connected device), or on the system default with `None`. Saved by bundle
    /// id; returns the bundle id and the choice. With [`Apply::Wait`], a device choice that could
    /// not be applied is an error naming why; it stays saved all the same.
    ///
    /// Decision record: `docs/adr/0029-audio-command-answers.md`.
    pub fn set_app_output(
        &self,
        app: &str,
        device: Option<&str>,
        apply: Apply,
    ) -> Result<(String, Option<Route>), Refused> {
        if !self.offers(Capability::AppOutput) {
            let missing = toolcrab_platform::Unsupported("playing one app on another device");
            return Err(Refused::Unlogged(missing.to_string()));
        }
        let rows = self.rows();
        let bundle = match resolve(&rows, app) {
            Ok(row) => {
                if let Some(reason) = self.denial(row) {
                    let why = format!("{} cannot be routed: {reason}", row.name);
                    return Err(Refused::Unlogged(why));
                }
                row.key().expect("controllable rows have an app id")
            }
            Err(error) if !app.contains('.') => return Err(Refused::Unlogged(error)),
            Err(_) => app.trim().to_string(),
        };
        if let Some(reason) = bundle_denial(&bundle, self.call_apps_allowed()) {
            let why = format!("{bundle} cannot be routed: {reason}");
            return Err(Refused::Unlogged(why));
        }
        let route = match device {
            None => None,
            Some(device) => {
                let devices = self.outputs();
                let device = resolve_device(&devices, device, AudioSide::Output)?;
                Some(Route {
                    uid: device.uid.clone(),
                    name: device.name.clone(),
                })
            }
        };
        {
            let mut routes = lock(&self.routes);
            match &route {
                Some(route) => {
                    routes.insert(bundle.clone(), route.clone());
                }
                None => {
                    routes.remove(&bundle);
                }
            }
        }
        lock(&self.errors).remove(&bundle);
        let saved = if self.persist(apply) {
            "saved"
        } else {
            "not saved"
        };
        let applied = self.reconcile(
            vec![bundle.clone()],
            apply == Apply::Wait && route.is_some(),
        );
        // A device that went meanwhile is left out of the plan, which then succeeds without it.
        let applied = applied.map_err(Refused::from).and_then(|()| match &route {
            Some(route) if apply == Apply::Wait => {
                route_connected(route, &self.outputs()).map_err(Refused::Unlogged)
            }
            _ => Ok(()),
        });
        self.notify();
        if apply == Apply::Wait
            && let (Some(route), Err(refused)) = (&route, applied)
        {
            let device = &route.name;
            return Err(refused
                .reworded(|why| format!("{bundle} on {device}: {saved}, not applied: {why}")));
        }
        Ok((bundle, route))
    }

    /// The app `bundle_id` as [`mute_at_zero`] sees it (its volume capped as it plays).
    pub fn app_level(&self, bundle_id: &str) -> Level {
        lock(&self.settings)
            .get(bundle_id)
            .copied()
            .unwrap_or_default()
            .capped(self.max_volume())
            .level()
    }

    /// How many apps [`Self::reset_volumes`] would change.
    pub fn saved_count(&self) -> usize {
        lock(&self.settings)
            .values()
            .filter(|setting| volume_reset(**setting) != **setting)
            .count()
    }

    /// True while at least one tap runs.
    pub fn has_taps(&self) -> bool {
        !lock(&self.meters).is_empty()
    }

    /// The system output mute: `None` when the output device has no mute control, when it could
    /// not be read, or while the service is not running.
    pub fn output_muted(&self) -> Option<bool> {
        self.answered_mute(AudioSide::Output).value()
    }

    /// Mutes (or unmutes) all sound: the system output mute of the default device, as the mute key
    /// does. `muted: None` toggles. With [`Apply::Wait`] the answer waits (up to 3 s) for the audio
    /// server; with [`Apply::Async`] it returns at once. [`Self::output_muted()`] shows the state
    /// asked for at once, and the one before again when the change fails. Unmuting at 0 % brings
    /// back the volume Toolcrab took to 0 ([`mute_at_zero`]). Returns the state asked for.
    pub fn mute_all(&self, muted: Option<bool>, apply: Apply) -> Result<bool, Refused> {
        self.set_mute(false, muted, apply)
    }

    /// The microphone mute (the default input device's own mute control): `None` when the
    /// input device has none, when it could not be read, or while the service is not running.
    pub fn input_muted(&self) -> Option<bool> {
        self.answered_mute(AudioSide::Input).value()
    }

    /// The mute of the default device of `side` as the system last answered, or as Toolcrab
    /// changed it since (`Absent` while stopped).
    pub fn answered_mute(&self, side: AudioSide) -> ControlState<bool> {
        lock(self.muted_state(side)).clone()
    }

    /// Mutes (or unmutes) the microphone through the default input device's mute control; `None`
    /// toggles. Like [`Self::mute_all`], for the input. A device without a mute control is
    /// reported, not emulated.
    pub fn mic_mute(&self, muted: Option<bool>, apply: Apply) -> Result<bool, Refused> {
        self.set_mute(true, muted, apply)
    }

    fn set_mute(&self, input: bool, muted: Option<bool>, apply: Apply) -> Result<bool, Refused> {
        let unlogged = |why: &str| Err(Refused::Unlogged(why.into()));
        let Some(control) = lock(&self.control).clone() else {
            return unlogged("per-app audio is not running");
        };
        let side = if input {
            AudioSide::Input
        } else {
            AudioSide::Output
        };
        let current = match self.answered_mute(side) {
            ControlState::Present(current) => current,
            ControlState::Absent => {
                let device = side_name(side);
                return unlogged(&format!("this {device} device has no mute control"));
            }
            ControlState::Failed(error) => {
                let why = unread_control(side, MUTE_CONTROL, &error);
                return Err(Refused::Logged(why));
            }
        };
        let muted = muted.unwrap_or(!current);
        let restore = self.device_level(side).and_then(|old| {
            let new = mute_at_zero(old, Change::Mute(muted), None);
            (new.volume != old.volume).then(|| {
                let volume = f32::from(new.volume) / 100.0;
                lock(&self.volumes).insert(side, ControlState::Present(volume));
                let used = self.remember_before_zero(side, new.before_zero);
                Restore { volume, used }
            })
        });
        let (reply, answer) = mpsc::channel();
        let reply = (apply == Apply::Wait).then_some(reply);
        *lock(self.muted_state(side)) = ControlState::Present(muted);
        lock(&self.mute_sent).insert(side, muted);
        if control
            .send(Message::SetMute {
                input,
                muted,
                previous: ControlState::Present(current),
                restore,
                reply,
            })
            .is_err()
        {
            return unlogged("per-app audio stopped");
        }
        if apply == Apply::Wait {
            match answer.recv_timeout(TAP_START_WAIT) {
                Ok(outcome) => outcome.map_err(Refused::Logged)?,
                Err(RecvTimeoutError::Timeout) => {
                    return unlogged("the audio server did not answer within 3 seconds");
                }
                Err(RecvTimeoutError::Disconnected) => return unlogged("per-app audio stopped"),
            }
        }
        Ok(muted)
    }

    /// The output balance of the default device, -100 (left) to 100 (right): `None` when the
    /// device has none (or the service is not running).
    pub fn output_balance(&self) -> Option<i32> {
        lock(&self.output_balance).shown
    }

    /// Reads the output balance again, off the main thread; the value follows with a change
    /// notification. The balance is not watched.
    pub fn refresh_balance(&self) {
        if let Some(control) = lock(&self.control).clone() {
            let _ = control.send(Message::ReadBalance);
        }
    }

    /// Sets the output balance to `balance` after [`snap_balance`], without waiting; returns the
    /// balance asked for, which [`Self::output_balance()`] shows at once. A failure is logged and
    /// the device's balance read again.
    pub fn set_output_balance(&self, balance: i32) -> Result<i32, String> {
        let Some(control) = lock(&self.control).clone() else {
            return Err("per-app audio is not running".into());
        };
        let balance = snap_balance(balance);
        let asked = {
            let mut state = lock(&self.output_balance);
            if state.shown.is_none() {
                return Err("this output device has no balance control".into());
            }
            state.shown = Some(balance);
            state.asked += 1;
            state.asked
        };
        if control.send(Message::SetBalance(balance, asked)).is_err() {
            return Err("per-app audio stopped".into());
        }
        self.notify();
        Ok(balance)
    }

    /// Asks for passive level meters on every app with an open stream, for [`METER_LEASE`] from
    /// now; when the calls stop, the meters stop. Returns at once; the meters start on the
    /// controller thread.
    pub fn keep_metering(&self) {
        if !renew(&self.metering_until) {
            self.ask_reconcile();
        }
    }

    fn metering(&self, now: Instant) -> bool {
        debug_meter() || lease_active(*lock(&self.metering_until), now)
    }

    /// Like [`Self::keep_metering`], for the sound panel only: it also holds the device levels (a
    /// view that must never start the microphone calls [`Self::keep_metering`] alone).
    pub fn keep_panel(&self) {
        let was_active = renew(&self.panel_until);
        self.keep_metering();
        if !was_active {
            self.ask_reconcile();
        }
    }

    fn panel_shown(&self, now: Instant) -> bool {
        lease_active(*lock(&self.panel_until), now)
    }

    /// [`Self::keep_panel`] for the strips layout, whose device strips always show: the device
    /// levels run whether the rows' device controls are open or not (that choice is kept).
    pub fn keep_strips(&self) {
        let was_active = renew(&self.strips_until);
        self.keep_panel();
        if !was_active {
            self.ask_reconcile();
        }
    }

    /// The device controls count as open: opened in the rows, or the strips are shown.
    fn device_controls_shown(&self, now: Instant) -> bool {
        self.device_controls_open() || lease_active(*lock(&self.strips_until), now)
    }

    fn ask_reconcile(&self) {
        if let Some(control) = lock(&self.control).clone() {
            let _ = control.send(Message::Reconcile {
                retry: Vec::new(),
                reply: None,
            });
        }
    }

    pub fn mic_listening(&self) -> bool {
        *lock(&self.mic_listening)
    }

    pub fn call_apps_allowed(&self) -> bool {
        *lock(&self.call_apps_allowed)
    }

    /// Lets call apps be controlled, or not; off, their taps go at once and they play untouched
    /// (their saved volumes are kept for when it is turned on again).
    pub fn set_call_apps_allowed(&self, on: bool) {
        let changed = std::mem::replace(&mut *lock(&self.call_apps_allowed), on) != on;
        if changed {
            self.ask_reconcile();
            self.notify();
        }
    }

    /// What this OS offers now (the service's source, or this session's before it starts).
    pub(crate) fn capabilities(&self) -> Capabilities {
        let source = lock(&self.capabilities).clone();
        source.map_or_else(toolcrab_platform::capabilities, |source| source())
    }

    pub(crate) fn offers(&self, capability: Capability) -> bool {
        self.capabilities().offers(Some(capability))
    }

    pub fn boost_allowed(&self) -> bool {
        *lock(&self.boost_allowed)
    }

    /// Allows a volume above 100 % where it waits for the switch, or not; off, a louder app
    /// plays at 100 % at once (its saved volume is kept for when it is turned on again).
    pub fn set_boost_allowed(&self, on: bool) {
        let changed = std::mem::replace(&mut *lock(&self.boost_allowed), on) != on;
        if changed {
            self.sync_taps(&lock(&self.settings));
            self.ask_reconcile();
            self.notify();
        }
    }

    /// The highest volume in percent the mixer offers now (see [`max_volume`]).
    pub fn max_volume(&self) -> u16 {
        max_volume(&self.capabilities(), self.boost_allowed())
    }

    /// The saved settings and those of the other `apps` (the default one) as they apply now
    /// ([`Self::as_played`]): an app without a setting still plays the master equalizer.
    fn effective_settings(&self, apps: &BTreeMap<String, Vec<Pid>>) -> BTreeMap<String, Setting> {
        let settings = lock(&self.settings);
        settings
            .keys()
            .chain(apps.keys())
            .map(|app| {
                let setting = settings.get(app).copied().unwrap_or_default();
                (app.clone(), self.as_played(setting))
            })
            .collect()
    }

    /// The `apps` whose only reason for a tap is the master's curve: their own setting plays
    /// untouched, they follow the master and have no route (`routes`).
    fn master_only(
        &self,
        apps: &BTreeMap<String, Vec<Pid>>,
        routes: &BTreeMap<String, String>,
    ) -> BTreeSet<String> {
        let settings = lock(&self.settings);
        apps.keys()
            .filter(|app| !routes.contains_key(*app))
            .filter(|app| {
                let own = settings.get(*app).copied().unwrap_or_default();
                own.plays_default() && !self.as_played(own).plays_default()
            })
            .cloned()
            .collect()
    }

    /// `setting` as this system keeps it: the volume at most [`Self::max_volume`], and the flat
    /// preset as its own where there is no app equalizer (one stored on another system stays in the
    /// file).
    fn as_here(&self, setting: Setting) -> Setting {
        let setting = setting.capped(self.max_volume());
        if self.offers(Capability::AppEqualizer) {
            setting
        } else {
            setting.with_equalizer(EqChoice::default())
        }
    }

    /// `setting` as it plays here ([`Self::as_here`]), the master equalizer that plays as its own
    /// while it follows ([`Setting::resolved`]).
    fn as_played(&self, setting: Setting) -> Setting {
        self.as_here(setting).resolved(self.master_played())
    }

    /// The points stored as the own ones of the app with this id text, playing or not.
    pub fn kept_points(&self, app_id: &str) -> EqPoints {
        let settings = lock(&self.settings);
        settings
            .get(app_id)
            .copied()
            .unwrap_or_default()
            .equalizer_points
    }

    /// The master equalizer as saved, whether or not it plays ([`Self::master_played`]).
    pub fn master_equalizer(&self) -> EqSetting {
        lock(&self.master_equalizer).setting()
    }

    /// What every app without its own equalizer plays: the master while it is on, else flat.
    pub fn master_played(&self) -> EqSetting {
        if self.master_on() {
            self.master_equalizer()
        } else {
            EqSetting::default()
        }
    }

    pub fn master_on(&self) -> bool {
        *lock(&self.master_on)
    }

    /// Lets the master equalizer play, or not; every app that follows it changes at once, and
    /// the saved master stays.
    pub fn set_master_on(&self, on: bool) {
        let changed = std::mem::replace(&mut *lock(&self.master_on), on) != on;
        if !changed {
            return;
        }
        let followers = {
            let settings = lock(&self.settings);
            self.sync_taps(&settings);
            let followers = self.followers(&settings);
            self.forget_errors(&followers);
            followers
        };
        // An error only says that the service does not run: it starts with `master_on` as set.
        let _ = self.reconcile(followers, false);
        self.notify();
    }

    /// The controllable apps that follow the master equalizer.
    fn followers(&self, settings: &BTreeMap<String, Setting>) -> Vec<String> {
        self.rows()
            .iter()
            .filter(|row| self.denial(row).is_none())
            .filter_map(AppRow::key)
            .filter(|key| settings.get(key).is_none_or(|own| own.equalizer.is_none()))
            .collect()
    }

    fn forget_errors(&self, apps: &[String]) {
        let mut errors = lock(&self.errors);
        for app in apps {
            errors.remove(app);
        }
    }

    /// Drops the errors of `apps` whose start a later change overtook, not one that undid a
    /// change.
    fn forget_overtaken_errors(&self, apps: &[String]) {
        lock(&self.errors).retain(|app, shown| shown.undid_change || !apps.contains(app));
    }

    /// Shows why the tap of `app` did not start; `undid_change`: its earlier setting is back.
    fn show_error(&self, app: String, error: TapError, undid_change: bool) {
        let mut errors = lock(&self.errors);
        let undid_change = undid_change || errors.get(&app).is_some_and(|old| old.undid_change);
        errors.insert(
            app,
            StartError {
                error,
                undid_change,
            },
        );
    }

    /// Changes the master equalizer by `change`; every app that follows it hears the new curve at
    /// once, and taps are made or removed where it needs or no longer needs one; earlier failures
    /// of those apps are forgotten. Saved as `apply` says. As in [`Self::update`], with
    /// [`Apply::Wait`] a new tap that fails is the error and the previous master is back, unless a
    /// newer change was made meanwhile ([`Master`]); where no new tap is needed it does not wait
    /// for the plan.
    pub fn set_master_equalizer(
        &self,
        change: impl FnOnce(EqSetting) -> EqSetting,
        apply: Apply,
    ) -> Result<EqSetting, Refused> {
        self.try_set_master_equalizer(|master| Ok(change(master)), apply)
    }

    /// [`Self::set_master_equalizer`] with a `change` that can refuse: then nothing changes.
    fn try_set_master_equalizer<E: From<String> + From<Refused>>(
        &self,
        change: impl FnOnce(EqSetting) -> Result<EqSetting, E>,
        apply: Apply,
    ) -> Result<EqSetting, E> {
        let changed = self.change_master(&lock(&self.settings), change, apply)?;
        let master = changed.setting;
        self.persist(apply);
        self.start_master(changed, apply)?;
        Ok(master)
    }

    /// The part of a master change under the settings lock; [`Self::start_master`] does the rest.
    fn change_master<E: From<String>>(
        &self,
        settings: &BTreeMap<String, Setting>,
        change: impl FnOnce(EqSetting) -> Result<EqSetting, E>,
        apply: Apply,
    ) -> Result<MasterChange, E> {
        let (setting, waiting) = {
            let mut master = lock(&self.master_equalizer);
            let changed = change(master.setting())?;
            let changed = changed.with_choice(self.known_choice(changed.choice)?);
            let waiting = match apply {
                Apply::Wait => Some(master.set_waiting(changed)),
                Apply::Async => {
                    master.set(changed);
                    None
                }
            };
            (changed, waiting)
        };
        self.sync_taps(settings);
        let followers = self.followers(settings);
        let tapped: BTreeSet<String> = lock(&self.meters).keys().cloned().collect();
        let needs_new_tap = followers.iter().any(|key| {
            let setting = settings.get(key).copied().unwrap_or_default();
            !tapped.contains(key) && !self.as_played(setting).plays_default()
        });
        self.forget_errors(&followers);
        Ok(MasterChange {
            setting,
            waiting,
            followers,
            needs_new_tap,
        })
    }

    /// Plans the taps of `change`; with [`Apply::Wait`] a refused new tap is the error, and the
    /// previous master is back.
    fn start_master(&self, change: MasterChange, apply: Apply) -> Result<(), Refused> {
        let wait = change.needs_new_tap && apply == Apply::Wait;
        let outcome = self.reconcile(change.followers, wait);
        if let Some(waiting) = change.waiting {
            let refused = matches!(outcome, Err(NotPlanned::Tap(_)));
            let went_back = {
                let settings = lock(&self.settings);
                let went_back = lock(&self.master_equalizer).settle(waiting, refused);
                if went_back {
                    self.sync_taps(&settings);
                }
                went_back
            };
            if went_back {
                self.persist(apply);
                self.ask_reconcile();
            }
        }
        self.notify();
        Ok(outcome?)
    }

    /// `choice` with the curve its preset has now; refused for a preset that is gone.
    fn known_choice(&self, choice: EqChoice) -> Result<EqChoice, String> {
        let known = lock(&self.presets).resolve(choice);
        known.ok_or_else(|| PRESET_GONE.into())
    }

    /// The user's own presets, in the order they were made.
    pub fn presets(&self) -> Presets {
        lock(&self.presets).clone()
    }

    /// Every preset with who plays it, in the order they were made.
    pub fn preset_uses(&self) -> Vec<PresetUse> {
        let settings = lock(&self.settings);
        let presets = self.presets();
        let uses = presets.list().iter().cloned();
        uses.map(|preset| self.use_of(&settings, preset)).collect()
    }

    fn use_of(&self, settings: &BTreeMap<String, Setting>, preset: Preset) -> PresetUse {
        let plays = |choice| matches!(choice, EqChoice::Saved(saved) if saved.id == preset.id);
        PresetUse {
            apps: settings
                .iter()
                .filter(|(_, setting)| setting.equalizer.is_some_and(plays))
                .map(|(app, _)| app.clone())
                .collect(),
            master: plays(self.master_equalizer().choice),
            preset,
        }
    }

    /// Refused where the presets, or `source`, cannot be used now.
    ///
    /// Decision record: `docs/adr/0029-audio-command-answers.md`.
    fn check_presets(&self, source: Option<PresetSource>) -> Result<(), String> {
        require_equalizer(self)?;
        if source == Some(PresetSource::Master) {
            require_master(self)?;
        }
        if lock(&self.control).is_none() {
            return Err("per-app audio is not running".into());
        }
        Ok(())
    }

    /// Saves what `source` plays as a new preset named `name`; `reserved` are the names it may not
    /// take ([`Presets::save`]). An error means that the list of presets did not change. The app or
    /// the master of `source` plays the preset afterwards; where it does not (yet), the preset is
    /// saved all the same and [`PresetSaved::source`] tells why. A tap that does not start is only
    /// known with [`Apply::Wait`].
    pub fn save_preset(
        &self,
        name: &str,
        source: PresetSource,
        reserved: &[String],
        apply: Apply,
    ) -> Result<PresetSaved, PresetChangeError> {
        self.check_presets(Some(source))?;
        let app = self.source_app(source)?;
        let (preset, change) = {
            let mut settings = lock(&self.settings);
            let curve = self.source_curve(&settings, source, app.as_ref())?;
            let preset = {
                let mut presets = lock(&self.presets);
                let id = presets.save(name, curve, reserved)?.id;
                presets.get(id).cloned().ok_or(PresetError::Unknown)?
            };
            let change = self.play_at_source(&mut settings, source, app, preset.saved(), apply)?;
            (preset, change)
        };
        let written = self.persist(apply);
        let saved = self.start_source(preset, change, written, apply);
        self.notify();
        Ok(saved)
    }

    /// The row and the key of the app that is `source`.
    fn source_app(&self, source: PresetSource) -> Result<Option<(AppRow, String)>, String> {
        match source {
            PresetSource::App(app) => self.controllable_row(app).map(Some),
            PresetSource::Master | PresetSource::Curve(_) => Ok(None),
        }
    }

    /// The curve to save from `source`, whose app is `app`.
    fn source_curve(
        &self,
        settings: &BTreeMap<String, Setting>,
        source: PresetSource,
        app: Option<&(AppRow, String)>,
    ) -> Result<SavedCurve, PresetChangeError> {
        match (source, app) {
            (PresetSource::Curve(curve), _) => Ok(curve),
            (_, Some((_, key))) => {
                let setting = settings.get(key).copied().unwrap_or_default();
                curve_to_save(setting.equalizer_with(self.master_played()))
            }
            (_, None) => curve_to_save(self.master_equalizer()),
        }
    }

    /// Makes `saved` the choice of `source`, whose app is `app`; [`Self::start_source`] does the
    /// rest.
    fn play_at_source(
        &self,
        settings: &mut BTreeMap<String, Setting>,
        source: PresetSource,
        app: Option<(AppRow, String)>,
        saved: SavedEq,
        apply: Apply,
    ) -> Result<SourceChange, String> {
        match (source, app) {
            (PresetSource::Curve(_), _) => Ok(SourceChange::None),
            (_, Some((row, key))) => {
                let change = |setting: &mut Setting| -> Result<(), String> {
                    *setting = setting.with_equalizer(saved);
                    Ok(())
                };
                let needs_new_tap = self.change_app(settings, &key, change)?;
                Ok(SourceChange::App {
                    row,
                    key,
                    needs_new_tap,
                })
            }
            (_, None) => {
                let change = |master: EqSetting| Ok::<_, String>(master.with_choice(saved));
                let changed = self.change_master(settings, change, apply)?;
                Ok(SourceChange::Master(changed))
            }
        }
    }

    /// Plans the taps of the source of `preset`, and tells what came of it; whether the preset
    /// is still its choice is read after the wait.
    fn start_source(
        &self,
        preset: Preset,
        change: SourceChange,
        written: bool,
        apply: Apply,
    ) -> PresetSaved {
        let (app, started) = match change {
            SourceChange::None => (None, Ok(())),
            SourceChange::App {
                row,
                key,
                needs_new_tap,
            } => {
                let started = self.start_app(&row, &key, needs_new_tap, apply);
                (Some(key), started.map(|_| ()))
            }
            SourceChange::Master(change) => (None, self.start_master(change, apply)),
        };
        let source = started.err().map(|why| {
            let users = self.use_of(&lock(&self.settings), preset.clone());
            let in_use = app.map_or(users.master, |app| users.apps.contains(&app));
            SourceNote {
                why: why.into(),
                in_use,
            }
        });
        PresetSaved {
            preset,
            source,
            written,
        }
    }

    /// Gives the preset `id` what `source` plays; every app that plays the preset and, through the
    /// master, every follower hears it at once, and taps are made or removed as needed. The app or
    /// the master of `source` plays the preset afterwards. Errors and [`PresetSaved::source`] as in
    /// [`Self::save_preset`]: with a note the preset is replaced all the same.
    pub fn replace_preset(
        &self,
        id: u32,
        source: PresetSource,
        apply: Apply,
    ) -> Result<PresetSaved, PresetChangeError> {
        self.check_presets(Some(source))?;
        let app = self.source_app(source)?;
        let (preset, change, others) = {
            let mut settings = lock(&self.settings);
            let curve = self.source_curve(&settings, source, app.as_ref())?;
            let preset = {
                let mut presets = lock(&self.presets);
                presets.replace(id, curve).ok_or(PresetError::Unknown)?;
                presets.get(id).cloned().ok_or(PresetError::Unknown)?
            };
            let saved = preset.saved();
            self.map_settings(&mut settings, |old| old.with_replaced_preset(saved));
            lock(&self.master_equalizer).replace_preset(saved);
            let change = self.play_at_source(&mut settings, source, app, saved, apply)?;
            self.sync_taps(&settings);
            let users = self.use_of(&settings, preset);
            let mut others = users.apps;
            if users.master && self.master_on() {
                others.extend(self.followers(&settings));
            }
            // `start_source` tries these again itself.
            others.retain(|other| match &change {
                SourceChange::None => true,
                SourceChange::App { key, .. } => other != key,
                SourceChange::Master(change) => !change.followers.contains(other),
            });
            self.forget_errors(&others);
            (users.preset, change, others)
        };
        let written = self.persist(apply);
        let saved = self.start_source(preset, change, written, apply);
        // An error only says that the service stopped meanwhile: the next start plays it.
        let _ = self.reconcile(others, false);
        self.notify();
        Ok(saved)
    }

    /// Renames the preset `id`; nothing that plays changes. `reserved` as in [`Self::save_preset`].
    /// An error means that the name did not change; there is never a [`PresetSaved::source`].
    pub fn rename_preset(
        &self,
        id: u32,
        name: &str,
        reserved: &[String],
        apply: Apply,
    ) -> Result<PresetSaved, PresetChangeError> {
        self.check_presets(None)?;
        let preset = {
            let mut presets = lock(&self.presets);
            presets.rename(id, name, reserved)?;
            presets.get(id).cloned().ok_or(PresetError::Unknown)?
        };
        let written = self.persist(apply);
        self.notify();
        Ok(PresetSaved {
            preset,
            source: None,
            written,
        })
    }

    /// Deletes the preset `id`. Who plays it keeps the sound as its own custom curve or points,
    /// over the ones it kept, so no tap changes. An error means that nothing was deleted.
    pub fn delete_preset(&self, id: u32, apply: Apply) -> Result<PresetDeleted, PresetChangeError> {
        self.check_presets(None)?;
        let used = {
            let mut settings = lock(&self.settings);
            let removed = lock(&self.presets).remove(id);
            let used = self.use_of(&settings, removed.ok_or(PresetError::Unknown)?);
            self.map_settings(&mut settings, |old| old.without_preset(id));
            lock(&self.master_equalizer).remove_preset(id);
            used
        };
        let written = self.persist(apply);
        self.notify();
        Ok(PresetDeleted { used, written })
    }

    /// Changes every app's setting, and what a refused tap puts back.
    fn map_settings(
        &self,
        settings: &mut BTreeMap<String, Setting>,
        change: impl Fn(Setting) -> Setting,
    ) {
        for setting in settings.values_mut() {
            *setting = change(*setting);
        }
        for setting in lock(&self.previous).values_mut() {
            *setting = change(*setting);
        }
    }

    /// After a change that can reach many apps: [`Self::sync_gain`] for every app with a tap, and
    /// no `previous` for one whose setting needs no tap (any more).
    fn sync_taps(&self, settings: &BTreeMap<String, Setting>) {
        lock(&self.previous).retain(|app, _| {
            let setting = settings.get(app).copied().unwrap_or_default();
            !self.as_played(setting).plays_default()
        });
        let tapped: Vec<String> = lock(&self.meters).keys().cloned().collect();
        for app in tapped {
            self.sync_gain(settings, &app);
        }
    }

    /// Why `row` is never controlled now (see [`denial`]), if so.
    fn denial(&self, row: &AppRow) -> Option<Denial> {
        denial(row.app_id.as_ref(), self.call_apps_allowed())
    }

    /// Tries a refused volume tap again each [`ANSWER_POLL`] for `period`, while the user may be
    /// allowing audio capture in the system's settings: once one starts, every refusal and its
    /// notice clear.
    pub fn retry_refused_for(&self, period: Duration) {
        *lock(&self.retry_refused_until) = Some(Instant::now() + period);
        self.ask_reconcile();
    }

    fn retrying_refused(&self, now: Instant) -> bool {
        lock(&self.retry_refused_until).is_some_and(|until| now < until)
    }

    /// Turns the microphone's level on or off. It starts or stops at once while the panel shows
    /// with its device controls open or as strips; else the choice is only kept.
    pub fn set_mic_listening(&self, on: bool) {
        let changed = std::mem::replace(&mut *lock(&self.mic_listening), on) != on;
        if changed {
            self.ask_reconcile();
            self.notify();
        }
    }

    pub fn device_controls_open(&self) -> bool {
        *lock(&self.device_controls_open)
    }

    /// Opens or closes the panel's device controls; closing stops the device levels at once unless
    /// the strips show (the listening choice is kept), opening starts them again while the panel
    /// shows.
    pub fn set_device_controls_open(&self, open: bool) {
        let changed = std::mem::replace(&mut *lock(&self.device_controls_open), open) != open;
        if changed {
            self.ask_reconcile();
            self.notify();
        }
    }

    /// The smoothed level (0–1) of each running device level, from the peaks since the previous
    /// call. One reader only.
    pub fn device_levels(&self) -> BTreeMap<AudioSide, f32> {
        let now = Instant::now();
        let meters = lock(&self.device_meters).clone();
        let mut levels = lock(&self.device_levels);
        levels.retain(|side, _| meters.contains_key(side));
        meters
            .into_iter()
            .map(|(side, meter)| {
                let peak = meter.take_display_peak();
                let (previous, at) = levels.get(&side).copied().unwrap_or((0.0, now));
                let level = smooth(previous, peak, now.saturating_duration_since(at));
                levels.insert(side, (level, now));
                (side, level)
            })
            .collect()
    }

    /// Why the level of `side` is wanted but not running (`None`: running, or not wanted).
    pub fn level_error(&self, side: AudioSide) -> Option<TapError> {
        lock(&self.device_errors).get(&side).cloned()
    }

    /// The volume (0..=1) of the default device of `side`: `None` without a device or a
    /// volume control, or when it could not be read.
    pub fn device_volume(&self, side: AudioSide) -> Option<f32> {
        lock(&self.volumes).get(&side)?.value()
    }

    /// The volume of the default device of `side` in dB, as of the last snapshot or the last
    /// change: `None` without a dB scale or where the OS gives none.
    pub fn device_volume_db(&self, side: AudioSide) -> Option<f32> {
        lock(&self.volume_dbs).get(&side).copied()
    }

    /// Sets the volume of the default device of `side` (clamped to 0..=1) without waiting, muting
    /// it at 0 % and unmuting it above ([`mute_at_zero`]; `start`: where a slider drag began).
    /// [`Self::device_volume`] and the mute show it at once. Returns the volume set.
    ///
    /// Decision record: `docs/adr/0036-audio-shown-state.md`.
    pub fn set_device_volume(
        &self,
        side: AudioSide,
        volume: f32,
        start: Option<Level>,
    ) -> Result<f32, String> {
        if volume.is_nan() {
            return Err("the volume is not a number".into());
        }
        let Some(control) = lock(&self.control).clone() else {
            return Err("per-app audio is not running".into());
        };
        let Some(old) = self.device_level(side) else {
            let state = lock(&self.volumes).get(&side).cloned();
            return Err(match state.as_ref().and_then(ControlState::failure) {
                Some(error) => unread_control(side, VOLUME_CONTROL, error),
                None => "this device has no volume control".into(),
            });
        };
        let volume = volume.clamp(0.0, 1.0);
        let change = Change::Volume {
            volume: device_percent(volume),
            start,
        };
        let new = mute_at_zero(old, change, None);
        let volume = if new.volume == 0 { 0.0 } else { volume };
        lock(&self.volumes).insert(side, ControlState::Present(volume));
        self.remember_before_zero(side, new.before_zero);
        if control.send(Message::SetVolume(side, volume)).is_err() {
            return Err("per-app audio stopped".into());
        }
        let sent = lock(&self.mute_sent).get(&side).copied();
        if let Some(muted) = new
            .muted
            .filter(|muted| new.muted != old.muted || sent.is_some_and(|sent| sent != *muted))
        {
            let shown = ControlState::Present(muted);
            let previous = std::mem::replace(&mut *lock(self.muted_state(side)), shown);
            lock(&self.mute_sent).insert(side, muted);
            let message = Message::SetMute {
                input: side == AudioSide::Input,
                muted,
                previous,
                restore: None,
                reply: None,
            };
            if control.send(message).is_err() {
                return Err("per-app audio stopped".into());
            }
        }
        self.notify();
        Ok(volume)
    }

    fn muted_state(&self, side: AudioSide) -> &Mutex<ControlState<bool>> {
        match side {
            AudioSide::Output => &self.output_muted,
            AudioSide::Input => &self.input_muted,
        }
    }

    fn default_device(&self, side: AudioSide) -> Option<String> {
        match side {
            AudioSide::Output => self.default_output(),
            AudioSide::Input => self.default_input(),
        }
    }

    /// The default device of `side` as [`mute_at_zero`] sees it; `None` without a volume control.
    pub fn device_level(&self, side: AudioSide) -> Option<Level> {
        let volume = self.device_volume(side)?;
        let key = (side, self.default_device(side));
        let before_zero = lock(&self.before_zero).get(&key).map(|entry| entry.volume);
        Some(Level {
            volume: device_percent(volume),
            muted: self.answered_mute(side).value(),
            before_zero,
        })
    }

    /// Sets the `before_zero` of the default device of `side`, the other devices' stay;
    /// returns the entry `None` removed.
    fn remember_before_zero(
        &self,
        side: AudioSide,
        volume: Option<u16>,
    ) -> Option<(DeviceKey, BeforeZero)> {
        let key = (side, self.default_device(side));
        let mut before_zero = lock(&self.before_zero);
        match volume {
            Some(volume) => {
                let seen_at_zero = before_zero
                    .get(&key)
                    .is_some_and(|entry| entry.seen_at_zero);
                before_zero.insert(
                    key,
                    BeforeZero {
                        volume,
                        seen_at_zero,
                    },
                );
                None
            }
            None => before_zero.remove(&key).map(|entry| (key, entry)),
        }
    }

    /// Follows the default devices' `volumes` from a snapshot: a device shown above 0 after it
    /// was shown at 0 was raised outside Toolcrab, so the volume before 0 no longer applies.
    fn saw_device_volumes(&self, volumes: &BTreeMap<AudioSide, ControlState<f32>>) {
        let keys: Vec<(DeviceKey, u16)> = volumes
            .iter()
            .filter_map(|(side, volume)| Some((*side, volume.value()?)))
            .map(|(side, volume)| ((side, self.default_device(side)), device_percent(volume)))
            .collect();
        let mut before_zero = lock(&self.before_zero);
        for (key, percent) in keys {
            match before_zero.get_mut(&key) {
                Some(entry) if percent == 0 => entry.seen_at_zero = true,
                Some(entry) if entry.seen_at_zero => {
                    before_zero.remove(&key);
                }
                _ => {}
            }
        }
    }

    /// The input devices now (empty while stopped or where the input cannot be chosen).
    pub fn inputs(&self) -> Vec<OutputDevice> {
        lock(&self.inputs).clone()
    }

    pub fn default_input(&self) -> Option<String> {
        lock(&self.default_input).clone()
    }

    /// Makes the input `device` (a UID or a unique name) the default without waiting; the new
    /// state arrives with the next update.
    pub fn set_default_input(&self, device: &str) -> Result<OutputDevice, String> {
        let inputs = self.inputs();
        let device = resolve_device(&inputs, device, AudioSide::Input)?.clone();
        let Some(control) = lock(&self.control).clone() else {
            return Err("per-app audio is not running".into());
        };
        control
            .send(Message::SetInput(device.uid.clone()))
            .map_err(|_| "per-app audio stopped".to_string())?;
        Ok(device)
    }

    /// The smoothed level (0–1) of every metered app (volume tap or passive meter), from the peaks
    /// since the previous call. One reader only.
    pub fn levels(&self) -> BTreeMap<String, f32> {
        let now = Instant::now();
        let mut meters = lock(&self.passive).clone();
        meters.extend(lock(&self.meters).clone());
        self.log_counters(&meters, now);
        let mut levels = lock(&self.levels);
        levels.retain(|app, _| meters.contains_key(app));
        meters
            .into_iter()
            .map(|(app, meter)| {
                let peak = meter.take_display_peak();
                let (previous, at) = levels.get(&app).copied().unwrap_or((0.0, now));
                let level = smooth(previous, peak, now.saturating_duration_since(at));
                levels.insert(app.clone(), (level, now));
                (app, level)
            })
            .collect()
    }

    /// Logs each tap's counters that grew since its last line ([`counters_line`]).
    fn log_counters(&self, meters: &BTreeMap<String, Arc<TapMeter>>, now: Instant) {
        let mut logged = lock(&self.counters_logged);
        logged.retain(|app, _| meters.contains_key(app));
        for (app, meter) in meters {
            let last = logged
                .entry(app.clone())
                .or_insert((TapCounters::default(), None));
            if let Some(line) = counters_line(app, last, meter.counters(), now) {
                log::info!("{line}");
            }
        }
    }

    /// The spectrum bands (0..=1, low first) of every metered app whose tap kept samples within
    /// [`SAMPLES_MAX_AGE`], and asks every tap to keep samples for [`METER_LEASE`] more. Taps keep
    /// none unless this is called, so the first call after a pause finds none.
    pub fn spectra(&self) -> BTreeMap<String, [f32; spectrum::BANDS]> {
        let now = Instant::now();
        let mut meters = lock(&self.passive).clone();
        meters.extend(lock(&self.meters).clone());
        let mut analyzer = lock(&self.analyzer);
        let analyzer = analyzer.get_or_insert_with(spectrum::Analyzer::new);
        let mut samples = [0.0f32; spectrum::FFT_SIZE];
        meters
            .into_iter()
            .filter_map(|(app, meter)| {
                meter.want_samples(now + METER_LEASE);
                meter
                    .latest_samples(&mut samples, now, SAMPLES_MAX_AGE)
                    .then(|| {
                        let rate = meter.sample_rate().unwrap_or(spectrum::FALLBACK_RATE);
                        (app, analyzer.bands(&samples, rate))
                    })
            })
            .collect()
    }

    /// The peaks of the app's tap since the last call, if it has a tap.
    pub fn take_levels(&self, bundle_id: &str) -> Option<TapLevels> {
        let meter = lock(&self.meters).get(bundle_id).cloned();
        let meter = meter.or_else(|| lock(&self.passive).get(bundle_id).cloned());
        meter.map(|meter| meter.take_levels())
    }

    /// The sample rate the app's equalizer runs at, once its volume tap knows it.
    pub fn equalizer_rate(&self, bundle_id: &str) -> Option<f32> {
        lock(&self.meters).get(bundle_id)?.sample_rate()
    }

    /// Changes the volume setting of `app` (bundle id or name). A new gain reaches an existing tap
    /// at once. With [`Apply::Wait`], a tap that must be started is waited for (up to 3 s), so its
    /// failure (such as a missing permission) is the error; without one the answer waits 250 ms at
    /// most for the new plan, else it shows the change with the state of the last plan. With
    /// [`Apply::Async`] the call returns at once and a failure shows up in [`Self::apps`] later.
    /// Either way a failed tap puts the app's previous setting back; one for a chosen device is
    /// first tried again, then on the default device.
    pub fn update(
        &self,
        app: &str,
        change: impl FnOnce(&mut Setting),
        apply: Apply,
    ) -> Result<AudioApp, Refused> {
        let change = |setting: &mut Setting| {
            change(setting);
            Ok(())
        };
        self.try_update(app, change, apply)
    }

    /// The row of `app` (bundle id or name) and its key; refused for an app that is never
    /// controlled.
    fn controllable_row(&self, app: &str) -> Result<(AppRow, String), String> {
        let rows = self.rows();
        let row = resolve(&rows, app)?;
        if let Some(reason) = self.denial(row) {
            return Err(format!("{} cannot be controlled: {reason}", row.name));
        }
        let key = row.key().expect("controllable rows have an app id");
        Ok((row.clone(), key))
    }

    /// [`Self::update`] with a `change` that can refuse: then nothing changes.
    fn try_update<E: From<String> + From<Refused>>(
        &self,
        app: &str,
        change: impl FnOnce(&mut Setting) -> Result<(), E>,
        apply: Apply,
    ) -> Result<AudioApp, E> {
        let (row, key) = self.controllable_row(app)?;
        let needs_new_tap = self.change_app(&mut lock(&self.settings), &key, change)?;
        self.persist(apply);
        Ok(self.start_app(&row, &key, needs_new_tap, apply)?)
    }

    /// The part of an app's change under the settings lock; [`Self::start_app`] does the rest.
    /// Returns whether the app needs a new tap.
    ///
    /// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
    fn change_app<E: From<String>>(
        &self,
        settings: &mut BTreeMap<String, Setting>,
        key: &str,
        change: impl FnOnce(&mut Setting) -> Result<(), E>,
    ) -> Result<bool, E> {
        let before = settings.get(key).copied().unwrap_or_default();
        let mut setting = before;
        change(&mut setting)?;
        if let Some(choice) = setting.equalizer {
            setting.equalizer = Some(self.known_choice(choice)?);
        }
        if setting.is_default() {
            settings.remove(key);
        } else {
            settings.insert(key.to_string(), setting);
        }
        let has_tap = self.sync_gain(settings, key);
        let needs_new_tap = !has_tap && !self.as_played(setting).plays_default();
        let mut previous = lock(&self.previous);
        if needs_new_tap {
            previous.entry(key.to_string()).or_insert(before);
        } else {
            previous.remove(key);
        }
        lock(&self.errors).remove(key);
        Ok(needs_new_tap)
    }

    /// Plans the tap of an app whose setting changed; with [`Apply::Wait`] a new tap that does not
    /// start is the error.
    ///
    /// Decision record: `docs/adr/0029-audio-command-answers.md`.
    fn start_app(
        &self,
        row: &AppRow,
        key: &str,
        needs_new_tap: bool,
        apply: Apply,
    ) -> Result<AudioApp, Refused> {
        let starts_tap = needs_new_tap && apply == Apply::Wait;
        let outcome = self.reconcile(vec![key.to_string()], starts_tap);
        self.notify();
        outcome?;
        if apply == Apply::Wait && !starts_tap {
            // The change holds already; a controller too busy to answer in time fails nothing.
            self.settled(SETTLE_WAIT);
        }
        let current = self
            .apps()
            .into_iter()
            .find(|app| app.key().as_deref() == Some(key));
        let gone = || {
            let mut app = self.apps_of(vec![row.clone()]).pop()?;
            app.playing = false;
            Some(app)
        };
        current
            .or_else(gone)
            .ok_or_else(|| Refused::Unlogged(format!("{} stopped using audio", row.name)))
    }

    /// Sets `app` back to 100 %, unmuted, centred and following the master equalizer, or every app
    /// when `app` is `None`, which also sets the master back to flat; the user's own presets stay.
    /// An app that is not running can be named by its bundle id. Returns the bundle ids that were
    /// reset; `apply` only says when it is saved: the taps follow later, and a failure shows up in
    /// [`Self::apps`].
    pub fn reset(&self, app: Option<&str>, apply: Apply) -> Result<Vec<String>, String> {
        let (reset, followers) = {
            let mut settings = lock(&self.settings);
            let reset: Vec<String> = match app {
                None => {
                    lock(&self.master_equalizer).set(EqSetting::default());
                    std::mem::take(&mut *settings).into_keys().collect()
                }
                Some(app) => {
                    let key = match resolve(&self.rows(), app) {
                        Ok(row) => row.key().unwrap_or_default(),
                        Err(error) => {
                            let stored = settings
                                .keys()
                                .find(|key| key.eq_ignore_ascii_case(app.trim()))
                                .cloned();
                            stored.ok_or(error)?
                        }
                    };
                    // Also without a stored setting: a change back to the default may wait too.
                    lock(&self.previous).remove(&key);
                    settings.remove(&key).map(|_| key).into_iter().collect()
                }
            };
            self.sync_taps(&settings);
            let followers = match app {
                None => self.followers(&settings),
                Some(_) => Vec::new(),
            };
            (reset, followers)
        };
        Ok(self.apply_reset(reset, followers, apply))
    }

    /// Sets every app back to 100 %, unmuted and centred, as [`Self::reset`] does for every app,
    /// but each keeps its equalizer choice and the master stays ([`volume_reset`]); an app left at
    /// the default setting is forgotten. Returns the bundle ids that changed.
    pub fn reset_volumes(&self, apply: Apply) -> Vec<String> {
        let reset: Vec<String> = {
            let mut settings = lock(&self.settings);
            let changed: Vec<String> = settings
                .iter()
                .filter(|(_, setting)| volume_reset(**setting) != **setting)
                .map(|(key, _)| key.clone())
                .collect();
            for key in &changed {
                let kept = volume_reset(settings[key]);
                if kept.is_default() {
                    settings.remove(key);
                } else {
                    settings.insert(key.clone(), kept);
                }
            }
            // What a refused tap puts back is reset too, also for an app that waits at 100 %.
            for setting in lock(&self.previous).values_mut() {
                *setting = volume_reset(*setting);
            }
            self.sync_taps(&settings);
            changed
        };
        self.apply_reset(reset, Vec::new(), apply)
    }

    /// Saves the settings of the apps `reset` changed (and the master equalizer), forgets the
    /// earlier failures of those apps and of the `followers` the master changed, and has their
    /// taps tried again where still needed; returns `reset`.
    fn apply_reset(&self, reset: Vec<String>, followers: Vec<String>, apply: Apply) -> Vec<String> {
        let changed = [reset.as_slice(), &followers].concat();
        self.forget_errors(&changed);
        self.persist(apply);
        let _ = self.reconcile(changed, false);
        self.notify();
        reset
    }

    /// Sets the gain, balance and equalizer of `app`'s tap, if it has one, from its current setting
    /// lowered by the ducking now; true when it has one. Without a volume or balance of the app's
    /// own an unrouted tap only lowers the app or plays an equalizer, so it is relative
    /// ([`TapGain::relative`]): the app keeps its own volume in the system mixer. Every gain write
    /// goes through here with the settings lock held (lock order: settings, then meters, then
    /// previous; the ramp last), so the last write always matches the last setting and a tap
    /// created meanwhile never keeps an older gain.
    fn sync_gain(&self, settings: &BTreeMap<String, Setting>, app: &str) -> bool {
        let meter = lock(&self.meters).get(app).cloned();
        if let Some(meter) = &meter {
            let setting = self.as_played(settings.get(app).copied().unwrap_or_default());
            let gain = self.gain_now(app, &setting);
            let routed = lock(&self.routed_taps).contains(app);
            let relative = setting.keeps_own_volume() && !routed;
            meter.set_level(gain, relative, setting.balance_factor());
            meter.set_equalizer(setting.equalizer_curve());
        }
        meter.is_some()
    }

    /// The gain of `app`'s tap at the played `setting`, lowered by the ducking now.
    fn gain_now(&self, app: &str, setting: &Setting) -> f32 {
        let factor = if duckable(app, self.call_apps_allowed()) {
            self.duck_factor(app, Instant::now())
        } else {
            1.0
        };
        ducked_gain(setting, factor)
    }

    /// The factor `app`'s volume is multiplied with at `now` (1: not lowered).
    fn duck_factor(&self, app: &str, now: Instant) -> f32 {
        let joined = lock(&self.duck_joined).get(app).copied();
        lock(&self.ramp).map_or(1.0, |ramp| ramp.factor_joined(now, joined))
    }

    /// True while the ramp waits for its taps (see [`Ramp::waiting`]).
    fn duck_waiting(&self) -> bool {
        lock(&self.ramp).is_some_and(|ramp| ramp.waiting)
    }

    /// True once no ducked gain changes any more (see [`Ramp::quiet`]).
    fn duck_quiet(&self, now: Instant) -> bool {
        let joined: Vec<Instant> = lock(&self.duck_joined).values().copied().collect();
        lock(&self.ramp).is_none_or(|ramp| ramp.quiet(now, joined))
    }

    /// The ducking as the planner sees it at `now`, with the apps that play now.
    fn duck_at(&self, now: Instant) -> Duck {
        let playing = lock(&self.rows)
            .iter()
            .filter(|row| row.playing)
            .filter_map(AppRow::key)
            .collect();
        let mut duck = lock(&self.ramp).map_or(Duck::NONE, |ramp| ramp.duck(now, playing));
        duck.calls = self.call_apps_allowed();
        duck
    }

    /// True while other apps are lowered or coming back.
    pub fn ducked(&self) -> bool {
        lock(&self.ramp).is_some_and(|ramp| ramp.duck(Instant::now(), BTreeSet::new()).active)
    }

    /// Lowers every other app to `level` of its own volume (`None`: brings them back); does
    /// nothing while the service is stopped. The saved volumes never change.
    pub fn duck(&self, level: Option<f32>) {
        if let Some(control) = lock(&self.control).clone() {
            let _ = control.send(Message::Duck(level));
        }
    }

    /// Ramps of these lengths from now on (see `Ramp::with_lengths`).
    #[cfg(test)]
    pub(crate) fn set_duck_lengths(&self, fall: Duration, rise: Duration) {
        *lock(&self.ramp) = Some(Ramp::with_lengths(Instant::now(), fall, rise));
    }

    #[cfg(test)]
    pub(crate) fn duck_ramp(&self) -> Option<Ramp> {
        *lock(&self.ramp)
    }

    /// Saves now ([`Apply::Wait`]) or soon; false when the save now failed.
    fn persist(&self, apply: Apply) -> bool {
        match apply {
            Apply::Wait => self.save(),
            Apply::Async => {
                if let Some(control) = lock(&self.control).clone() {
                    let _ = control.send(Message::SaveSoon);
                }
                true
            }
        }
    }

    /// False when the file could not be written (the error is logged).
    fn save(&self) -> bool {
        let store = lock(&self.store).clone();
        if let Some(store) = store
            && let Err(error) = store.save_all(
                &lock(&self.settings),
                &lock(&self.routes),
                lock(&self.master_equalizer).setting(),
                &lock(&self.presets),
            )
        {
            log::error!("cannot save the app volumes: {error:#}");
            return false;
        }
        true
    }

    /// Returns once the controller has handled all it was asked before, without a re-plan of its
    /// own (`planned` would hide a missing one).
    #[cfg(test)]
    pub(crate) fn handled(&self) {
        assert!(
            self.settled(Duration::from_secs(10)),
            "the controller answers"
        );
    }

    /// Waits until the controller has handled all it was asked before, `limit` at most; false
    /// when it has not, or does not run.
    fn settled(&self, limit: Duration) -> bool {
        let Some(control) = lock(&self.control).clone() else {
            return false;
        };
        let (reply, answer) = mpsc::channel();
        control.send(Message::Handled(reply)).is_ok() && answer.recv_timeout(limit).is_ok()
    }

    /// Whether a change waits for its write, after all the controller was asked before.
    #[cfg(test)]
    pub(crate) fn save_due(&self) -> bool {
        let control = lock(&self.control).clone().expect("the service runs");
        let (reply, answer) = mpsc::channel();
        control.send(Message::SaveDue(reply)).unwrap();
        let limit = Duration::from_secs(10);
        answer.recv_timeout(limit).expect("the controller answers")
    }

    /// How long the controller waits before it acts without a message (`None`: never), the ducking's
    /// steps and the starved check aside, after all it was asked before.
    #[cfg(test)]
    pub(crate) fn next_wake(&self) -> Option<Duration> {
        self.handled();
        let control = lock(&self.control).clone().expect("the service runs");
        let (reply, answer) = mpsc::channel();
        control.send(Message::NextWake(reply)).unwrap();
        let limit = Duration::from_secs(10);
        answer.recv_timeout(limit).expect("the controller answers")
    }

    /// How many looks for a starved input the controller has finished so far.
    #[cfg(test)]
    pub(crate) fn starved_checks(&self) -> usize {
        self.starved_checks
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// How often the controller has acted without a message so far, as at the end of a lease it
    /// waited for; the ducking's steps and the starved check aside.
    #[cfg(test)]
    pub(crate) fn lone_rounds(&self) -> usize {
        self.lone_rounds.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Runs the panel's and the app meters' leases for `time` from now; the strips' lease stays.
    #[cfg(test)]
    pub(crate) fn hold_panel(&self, time: Duration) {
        let until = Some(Instant::now() + time);
        *lock(&self.panel_until) = until;
        *lock(&self.metering_until) = until;
        self.handled();
    }

    /// How many re-plans changes have queued so far, handled or not.
    #[cfg(test)]
    pub(crate) fn replans_queued(&self) -> usize {
        self.replans_queued
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Re-plans the taps and returns once the controller has done it and all it was asked before.
    #[cfg(test)]
    pub(crate) fn planned(&self) -> Result<(), Refused> {
        Ok(self.reconcile(Vec::new(), true)?)
    }

    /// Asks the controller to re-plan; with `wait`, returns the first failure among `retry`.
    fn reconcile(&self, retry: Vec<String>, wait: bool) -> Result<(), NotPlanned> {
        let unlogged = |why: &str| Err(NotPlanned::Other(Refused::Unlogged(why.into())));
        let Some(control) = lock(&self.control).clone() else {
            return unlogged("per-app audio is not running");
        };
        let (reply, answer) = mpsc::channel();
        let reply = wait.then_some(reply);
        if control.send(Message::Reconcile { retry, reply }).is_err() {
            return unlogged("per-app audio stopped");
        }
        #[cfg(test)]
        self.replans_queued
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if !wait {
            return Ok(());
        }
        match answer.recv_timeout(TAP_START_WAIT) {
            Ok(outcome) => outcome,
            Err(RecvTimeoutError::Timeout) => {
                unlogged("the audio tap did not start within 3 seconds; check `audio list` later")
            }
            Err(RecvTimeoutError::Disconnected) => unlogged("per-app audio stopped"),
        }
    }
}

/// Extends `lease` to [`METER_LEASE`] from now; whether it was still running.
fn renew(lease: &Mutex<Option<Instant>>) -> bool {
    let now = Instant::now();
    let mut until = lock(lease);
    let was_active = lease_active(*until, now);
    *until = Some(now + METER_LEASE);
    was_active
}

/// `TOOLCRAB_DEBUG_METER=1`: meters run without the mixer on screen, and their starts and
/// stops are logged. For diagnosing meters from the command line.
fn debug_meter() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("TOOLCRAB_DEBUG_METER").is_some_and(|v| v == "1"))
}

/// Runs the controller thread while it exists.
pub struct AudioService {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    players: Option<JoinHandle<()>>,
}

impl AudioService {
    /// Loads the remembered volumes from `store`, starts watching `source` and applies the volumes
    /// to apps as they appear. With `players`, the apps' own media players are read on every audio
    /// change and on [`Shared::refresh_players`]. `capabilities` says what this OS offers, asked
    /// again whenever it matters.
    pub fn start(
        source: Box<dyn AudioSource>,
        owner: OwnerLookup,
        self_pid: Pid,
        shared: Arc<Shared>,
        store: VolumeStore,
        players: Option<Arc<dyn Players>>,
        capabilities: CapabilitySource,
    ) -> Result<Self> {
        *lock(&shared.capabilities) = Some(capabilities);
        let saved = store.load_all().unwrap_or_else(|error| {
            log::warn!("app volumes start empty: {error:#}");
            store::Saved::default()
        });
        *lock(&shared.settings) = saved.apps;
        *lock(&shared.routes) = saved.outputs;
        lock(&shared.master_equalizer).set(saved.master_equalizer);
        {
            let mut presets = lock(&shared.presets);
            *presets = saved.presets.after(&presets);
        }
        *lock(&shared.store) = Some(store);

        let players = match players {
            Some(players) => {
                let (control, messages) = mpsc::channel();
                *lock(&shared.players_control) = Some(control);
                let shared = shared.clone();
                Some(
                    thread::Builder::new()
                        .name("toolcrab-audio-players".into())
                        .spawn(move || run_players(players.as_ref(), &shared, &messages))
                        .context("cannot start the media players thread")?,
                )
            }
            None => None,
        };
        let (sender, messages) = mpsc::channel();
        let updates = sender.clone();
        let watch = source.watch(Box::new(move |update| {
            let _ = updates.send(Message::Update(update));
        }))?;
        *lock(&shared.control) = Some(sender);
        let controller = Controller {
            source,
            owner,
            self_pid,
            shared: shared.clone(),
            taps: BTreeMap::new(),
            failed: BTreeMap::new(),
            refused: BTreeMap::new(),
            start_errors: BTreeMap::new(),
            meter_taps: BTreeMap::new(),
            meter_failed: BTreeMap::new(),
            output: None,
            lookup_failed: BTreeMap::new(),
            lookup_retries: LookupRetries::default(),
            look_failed: None,
            controls_failed: BTreeMap::new(),
            balance_read_for: None,
            system: None,
            device_volumes: BTreeMap::new(),
            route_failed: BTreeMap::new(),
            route_attempts: BTreeMap::new(),
            levels: BTreeMap::new(),
            mic_refused_missing: false,
            duck_moving: false,
            duck_began: None,
            quiet_since: BTreeMap::new(),
            lingering: BTreeSet::new(),
            starved_check: Instant::now() + STARVED_POLL,
            starved_rebuilt: BTreeMap::new(),
        };
        let thread = thread::Builder::new()
            .name("toolcrab-audio-control".into())
            .spawn(move || controller.run(messages, watch))
            .context("cannot start the audio controller thread")?;
        Ok(Self {
            shared,
            thread: Some(thread),
            players,
        })
    }
}

/// Reads the players when asked (once for a queue of asks) and sends commands, until the
/// service drops its sender.
fn run_players(players: &dyn Players, shared: &Shared, messages: &mpsc::Receiver<PlayerMessage>) {
    while let Ok(first) = messages.recv() {
        let mut read = false;
        for message in std::iter::once(first).chain(messages.try_iter()) {
            match message {
                PlayerMessage::Read => read = true,
                PlayerMessage::Command { player, command } => {
                    match players.command(&player, command) {
                        Ok(()) => {
                            for facts in lock(&shared.players).iter_mut() {
                                if facts.player.id == player {
                                    facts.player.status =
                                        status_after(command, facts.player.status);
                                }
                            }
                            shared.notify();
                        }
                        Err(error) => log::error!("cannot play or pause {player}: {error}"),
                    }
                }
            }
        }
        if read {
            match players.list() {
                Ok(found) => {
                    let changed = *lock(&shared.players) != found;
                    *lock(&shared.players) = found;
                    if changed {
                        shared.notify();
                    }
                }
                Err(error) => log::error!("cannot read the media players: {error}"),
            }
        }
    }
}

impl Drop for AudioService {
    /// Decision record: `docs/adr/0030-audio-ducking-fades.md`.
    fn drop(&mut self) {
        if let Some(control) = lock(&self.shared.control).take() {
            let _ = control.send(Message::Stop);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        lock(&self.shared.players_control).take();
        if let Some(thread) = self.players.take() {
            let _ = thread.join();
        }
        lock(&self.shared.players).clear();
        *lock(&self.shared.players_asked) = None;
        lock(&self.shared.rows).clear();
        lock(&self.shared.meters).clear();
        lock(&self.shared.passive).clear();
        lock(&self.shared.levels).clear();
        *lock(&self.shared.output_muted) = ControlState::Absent;
        *lock(&self.shared.input_muted) = ControlState::Absent;
        {
            let mut state = lock(&self.shared.output_balance);
            state.shown = None;
            state.applied = state.asked;
        }
        *lock(&self.shared.metering_until) = None;
        *lock(&self.shared.panel_until) = None;
        *lock(&self.shared.strips_until) = None;
        lock(&self.shared.device_meters).clear();
        lock(&self.shared.device_levels).clear();
        lock(&self.shared.device_errors).clear();
        lock(&self.shared.volumes).clear();
        lock(&self.shared.volume_dbs).clear();
        lock(&self.shared.mute_sent).clear();
        lock(&self.shared.devices).clear();
        *lock(&self.shared.default_output) = None;
        lock(&self.shared.inputs).clear();
        *lock(&self.shared.default_input) = None;
        lock(&self.shared.default_devices).clear();
        lock(&self.shared.errors).clear();
        lock(&self.shared.master_left_out).clear();
        lock(&self.shared.previous).clear();
        lock(&self.shared.duck_joined).clear();
        if let Some(ramp) = lock(&self.shared.ramp).as_mut() {
            *ramp = Ramp::with_lengths(Instant::now(), ramp.fall, ramp.rise);
        }
        self.shared.notify();
    }
}

struct ActiveTap {
    /// Only held: dropping it removes the tap. Its gain is set through [`Shared::meters`].
    _tap: Box<dyn VolumeTap>,
    target: TapTarget,
}

struct Controller {
    source: Box<dyn AudioSource>,
    owner: OwnerLookup,
    self_pid: Pid,
    shared: Arc<Shared>,
    taps: BTreeMap<String, ActiveTap>,
    /// Volume taps that failed in a way that can heal, retried with a backoff.
    failed: BTreeMap<String, FailedStart>,
    /// Volume taps that failed in a way that cannot heal ([`can_heal`]: a missing permission, no
    /// audio thread); retried only on the user's next change of that app, when its target changes, or when [`Shared::retry_refused_for`] finds that audio
    /// capture is allowed now.
    refused: BTreeMap<String, TapTarget>,
    /// Why taps failed to start since the last [`Message::Reconcile`] came, for its reply.
    /// [`Shared::errors`] alone will not do: a newer command may have cleared its entry already.
    start_errors: BTreeMap<String, TapError>,
    /// Passive meter taps, by bundle id.
    meter_taps: BTreeMap<String, ActiveTap>,
    meter_failed: BTreeMap<String, FailedStart>,
    output: Option<String>,
    /// Why the last lookup of a default device failed, for the sides where it did.
    lookup_failed: BTreeMap<AudioSide, TapError>,
    lookup_retries: LookupRetries,
    /// Why the last [`Controller::look_again`] gave no snapshot, as logged.
    look_failed: Option<String>,
    /// The failures [`control_failure_line`] logged last.
    controls_failed: FailedControls,
    /// The default output device whose balance was read last (`Some(None)`: no device).
    balance_read_for: Option<Option<String>>,
    /// The last known system output ([`system::known_after`]), for the volume notice.
    system: Option<SystemOutput>,
    /// The device volumes of the last snapshot, shown again when a change of them fails.
    device_volumes: BTreeMap<AudioSide, ControlState<f32>>,
    /// Routes that failed twice (app → device UID); the app plays on the default until the
    /// device list changes or the user chooses again.
    route_failed: BTreeMap<String, String>,
    route_attempts: BTreeMap<String, u32>,
    /// The device levels by side: the device measured, and the level or why it did not start (see
    /// [`plan_device_levels`]).
    levels: BTreeMap<AudioSide, DeviceLevel<Box<dyn VolumeTap>>>,
    /// The microphone level was refused access while the permission read missing; it starts
    /// again once the permission reads allowed.
    mic_refused_missing: bool,
    /// The ducking ramp has moved and its end is not written yet: gains are written each
    /// [`DUCK_STEP`].
    duck_moving: bool,
    /// When the last duck message came (for the timing in the debug log).
    duck_began: Option<Instant>,
    /// When each controllable app was first seen not playing (see [`track_quiet`]).
    quiet_since: BTreeMap<String, Instant>,
    /// The apps whose tap is no longer needed but stays for now (see [`linger`]).
    lingering: BTreeSet<String>,
    /// When the volume taps are next looked at for a starved input (see
    /// [`Controller::heal_starved`]).
    starved_check: Instant,
    /// When each app's starved tap was last rebuilt.
    starved_rebuilt: BTreeMap<String, Instant>,
}

impl Controller {
    /// Decision record: `docs/adr/0029-audio-command-answers.md`.
    /// Decision record: `docs/adr/0030-audio-ducking-fades.md`.
    /// Decision record: `docs/adr/0036-audio-shown-state.md`.
    /// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
    fn run(mut self, messages: mpsc::Receiver<Message>, watch: Box<dyn AudioWatch>) {
        let mut saving = Debounce::new(SAVE_DELAY);
        loop {
            let now = Instant::now();
            if !self.taps.is_empty() && now >= self.starved_check {
                self.heal_starved(now);
                self.starved_check = now + STARVED_POLL;
                #[cfg(test)]
                self.shared
                    .starved_checks
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let starved =
                (!self.taps.is_empty()).then(|| self.starved_check.saturating_duration_since(now));
            let lease = (!self.meter_taps.is_empty() && !debug_meter()).then(|| {
                lock(&self.shared.metering_until)
                    .map_or(Duration::ZERO, |until| until.saturating_duration_since(now))
            });
            let panel = (!self.levels.is_empty()).then(|| {
                lock(&self.shared.panel_until)
                    .map_or(Duration::ZERO, |until| until.saturating_duration_since(now))
            });
            // Only a lease still running: a spent one would wake the loop at once, again and again.
            let strips = (!self.levels.is_empty())
                .then(|| *lock(&self.shared.strips_until))
                .flatten()
                .filter(|until| *until > now)
                .map(|until| until - now);
            let retry = next_retry(self.meter_failed.values().chain(self.failed.values()), now);
            let answer = (awaiting_answer(&self.levels)
                || self.mic_refused_missing
                || (self.shared.retrying_refused(now) && self.refused_pids().is_some()))
            .then_some(ANSWER_POLL);
            let lingered = self
                .linger_end()
                .map(|end| end.saturating_duration_since(now));
            let others = [
                saving.wait(now),
                lease,
                panel,
                strips,
                retry,
                self.lookup_retries.wait(now),
                answer,
                lingered,
            ]
            .into_iter()
            .flatten()
            .min();
            let duck = self.duck_moving.then_some(DUCK_STEP);
            let wait = others.into_iter().chain(duck).chain(starved).min();
            let message = match wait {
                Some(wait) => match messages.recv_timeout(wait) {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Timeout) => {
                        if self.duck_moving {
                            self.step_duck();
                        }
                        if (duck.is_some() || starved.is_some())
                            && others.is_none_or(|others| Instant::now() < now + others)
                        {
                            continue;
                        }
                        if saving.take_due(Instant::now()) {
                            self.shared.save();
                        }
                        let now = Instant::now();
                        if self.shared.retrying_refused(now) {
                            self.try_refused();
                        }
                        if self.lookup_retries.take_due(now) {
                            self.look_again();
                        }
                        if next_retry(self.failed.values(), now) == Some(Duration::ZERO)
                            || self.linger_end().is_some_and(|end| end <= now)
                        {
                            self.reconcile();
                            self.shared.notify();
                        } else {
                            if !self.meter_taps.is_empty() || !self.meter_failed.is_empty() {
                                let volume_apps: BTreeSet<String> =
                                    self.taps.keys().cloned().collect();
                                self.reconcile_meters(&volume_apps);
                            }
                            self.reconcile_levels();
                            self.shared.notify();
                        }
                        #[cfg(test)]
                        self.shared
                            .lone_rounds
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match messages.recv() {
                    Ok(message) => message,
                    Err(_) => break,
                },
            };
            match message {
                Message::Update(Ok(snapshot)) => {
                    *lock(&self.shared.rows) =
                        group(&snapshot.processes, self.owner.as_ref(), self.self_pid);
                    let read_at = Instant::now();
                    for (side, device) in [
                        (AudioSide::Output, &snapshot.default_output),
                        (AudioSide::Input, &snapshot.default_input),
                    ] {
                        let failure = device.failure();
                        self.lookup_retries.saw(side, failure, read_at);
                        if let Some(line) =
                            lookup_failure_line(&mut self.lookup_failed, side, failure)
                        {
                            log::error!("{line}");
                        }
                    }
                    for (side, control, device, failure) in [
                        (
                            AudioSide::Output,
                            MUTE_CONTROL,
                            &snapshot.default_output,
                            snapshot.output_muted.failure(),
                        ),
                        (
                            AudioSide::Output,
                            VOLUME_CONTROL,
                            &snapshot.default_output,
                            snapshot.output_volume.failure(),
                        ),
                        (
                            AudioSide::Input,
                            MUTE_CONTROL,
                            &snapshot.default_input,
                            snapshot.input_muted.failure(),
                        ),
                        (
                            AudioSide::Input,
                            VOLUME_CONTROL,
                            &snapshot.default_input,
                            snapshot.input_volume.failure(),
                        ),
                    ] {
                        let failed = &mut self.controls_failed;
                        if let Some(line) =
                            control_failure_line(failed, (side, control), device, failure)
                        {
                            log::error!("{line}");
                        }
                    }
                    let output = snapshot.default_output.uid().map(str::to_string);
                    let input = snapshot.default_input.uid().map(str::to_string);
                    let system = SystemOutput {
                        device: output.clone(),
                        muted: snapshot.output_muted.value(),
                        volume: snapshot.output_volume.value(),
                    };
                    if let Some(notice) = volume_notice(self.system.as_ref(), &system) {
                        log::info!(
                            "{}",
                            system::volume_notice_line(self.system.as_ref(), &system)
                        );
                        lock(&self.shared.notifier).notice(notice);
                    }
                    self.system = Some(system::known_after(self.system.as_ref(), &system));
                    let devices_changed = *lock(&self.shared.devices) != snapshot.outputs;
                    if devices_changed {
                        self.route_failed.clear();
                        self.route_attempts.clear();
                    }
                    let previous = lock(&self.shared.default_output).clone();
                    if previous.is_some()
                        && previous != output
                        && let Some(device) = snapshot
                            .outputs
                            .iter()
                            .find(|device| Some(&device.uid) == output.as_ref())
                    {
                        lock(&self.shared.notifier).notice(output_notice(device));
                    }
                    let previous_input = lock(&self.shared.default_input).clone();
                    for (side, previous, now, devices) in [
                        (AudioSide::Output, &previous, &output, &snapshot.outputs),
                        (AudioSide::Input, &previous_input, &input, &snapshot.inputs),
                    ] {
                        if !self.lookup_failed.contains_key(&side)
                            && let Some(line) = default_change_line(
                                side,
                                previous.as_deref(),
                                now.as_deref(),
                                devices,
                            )
                        {
                            log::info!("{line}");
                        }
                    }
                    *lock(&self.shared.devices) = snapshot.outputs;
                    *lock(&self.shared.default_output) = output.clone();
                    self.output = output;
                    *lock(&self.shared.output_muted) = snapshot.output_muted;
                    *lock(&self.shared.input_muted) = snapshot.input_muted;
                    self.device_volumes = BTreeMap::from([
                        (AudioSide::Output, snapshot.output_volume),
                        (AudioSide::Input, snapshot.input_volume),
                    ]);
                    *lock(&self.shared.volumes) = self.device_volumes.clone();
                    *lock(&self.shared.volume_dbs) = [AudioSide::Output, AudioSide::Input]
                        .into_iter()
                        .filter_map(|side| Some((side, self.source.volume_db(side)?)))
                        .collect();
                    *lock(&self.shared.inputs) = snapshot.inputs;
                    *lock(&self.shared.default_input) = input;
                    *lock(&self.shared.default_devices) = BTreeMap::from([
                        (AudioSide::Output, snapshot.default_output),
                        (AudioSide::Input, snapshot.default_input),
                    ]);
                    self.shared.saw_device_volumes(&self.device_volumes);
                    if self.balance_read_for.as_ref() != Some(&self.output) {
                        self.balance_read_for = Some(self.output.clone());
                        self.read_balance();
                    }
                    self.reconcile();
                    self.shared.notify();
                    self.shared.ask_players();
                }
                Message::Update(Err(error)) => {
                    log::error!("cannot read audio processes: {error:#}")
                }
                Message::Reconcile { retry, reply } => {
                    self.start_errors.clear();
                    for app in &retry {
                        self.forget_failures(app);
                    }
                    self.shared.forget_overtaken_errors(&retry);
                    self.reconcile();
                    if let Some(reply) = reply {
                        let _ = reply.send(retry.iter().try_for_each(|app| self.outcome(app)));
                    }
                    self.shared.notify();
                }
                Message::SetOutput { uid, reply } => {
                    let outcome = self
                        .source
                        .set_default_output(&uid)
                        .map_err(|error| format!("{error:#}"));
                    if let Err(error) = &outcome {
                        log::error!("cannot switch the output device: {error}");
                        // A choice that failed may have hidden the pickers (a withdrawn capability).
                        self.shared.notify();
                    }
                    if let Some(reply) = reply {
                        let _ = reply.send(outcome);
                    }
                }
                Message::ReadBalance => {
                    self.read_balance();
                    self.shared.notify();
                }
                Message::SetBalance(balance, asked) => {
                    let set = self.source.set_output_balance(balance_to_platform(balance));
                    {
                        let mut state = lock(&self.shared.output_balance);
                        state.applied = state.applied.max(asked);
                        if set.is_ok() && state.asked == asked {
                            state.shown = Some(balance);
                        }
                    }
                    if let Err(error) = set {
                        log::error!("cannot change the output balance: {error:#}");
                        self.read_balance();
                    }
                    self.shared.notify();
                }
                Message::SetMute {
                    input,
                    muted,
                    previous,
                    restore,
                    reply,
                } => {
                    let side = if input {
                        AudioSide::Input
                    } else {
                        AudioSide::Output
                    };
                    let outcome = match restore {
                        Some(restore) => self.restore_volume(side, restore),
                        None => Ok(()),
                    }
                    .and_then(|()| {
                        if input {
                            self.source.set_input_mute(muted)
                        } else {
                            self.source.set_output_mute(muted)
                        }
                        .map_err(|error| format!("{error:#}"))
                    });
                    *lock(self.shared.muted_state(side)) = if outcome.is_ok() {
                        ControlState::Present(muted)
                    } else {
                        previous
                    };
                    self.shared.notify();
                    if let Err(error) = &outcome {
                        let name = if input { "microphone" } else { "output" };
                        log::error!("cannot change the {name} mute: {error}");
                    }
                    if let Some(reply) = reply {
                        let _ = reply.send(outcome);
                    }
                }
                Message::SetVolume(side, volume) => {
                    if let Err(error) = self.source.set_volume(side, volume) {
                        log::error!("cannot change the {side:?} volume: {error:#}");
                        *lock(&self.shared.volumes) = self.device_volumes.clone();
                        self.shared.notify();
                    } else {
                        let db = self.source.volume_db(side);
                        let mut dbs = lock(&self.shared.volume_dbs);
                        match db {
                            Some(db) => dbs.insert(side, db),
                            None => dbs.remove(&side),
                        };
                        drop(dbs);
                        self.shared.notify();
                    }
                }
                Message::SetInput(uid) => {
                    if let Err(error) = self.source.set_default_input(&uid) {
                        log::error!("cannot switch the input device: {error:#}");
                        self.shared.notify();
                    }
                }
                Message::SaveSoon => saving.poke(Instant::now()),
                Message::Duck(level) => {
                    let now = Instant::now();
                    self.duck_began = Some(now);
                    log::debug!("duck: level {level:?}");
                    {
                        let mut ramp = lock(&self.shared.ramp);
                        let ramp = ramp.get_or_insert_with(|| Ramp::idle(now));
                        let before = *ramp;
                        ramp.toward(level.unwrap_or(1.0), now);
                        // A repeat of the target keeps its ramp running.
                        ramp.waiting = *ramp != before;
                    }
                    self.duck_moving = true;
                    self.reconcile();
                    let start = Instant::now();
                    let ramp = lock(&self.shared.ramp).as_mut().and_then(|ramp| {
                        let waited = ramp.waiting;
                        ramp.go(start);
                        waited.then_some(*ramp)
                    });
                    if let Some(ramp) = ramp {
                        log::debug!(
                            "duck: ramp {:.2} -> {:.2} over {} ms starts {} ms after the duck",
                            ramp.from,
                            ramp.to,
                            ramp.length.as_millis(),
                            start.duration_since(now).as_millis()
                        );
                    }
                    self.shared.notify();
                }
                Message::Handled(reply) => {
                    let _ = reply.send(());
                }
                #[cfg(test)]
                Message::SaveDue(reply) => {
                    let _ = reply.send(saving.wait(Instant::now()).is_some());
                }
                #[cfg(test)]
                Message::NextWake(reply) => {
                    let _ = reply.send(others);
                }
                Message::Stop => break,
            }
        }
        if saving.wait(Instant::now()).is_some() {
            self.shared.save();
        }
        self.taps.clear();
        self.meter_taps.clear();
        self.levels.clear();
        lock(&self.shared.meters).clear();
        lock(&self.shared.passive).clear();
        drop(watch);
    }

    /// Reads the audio system once more and queues the snapshot as an update; the running watch
    /// stays. A failure to read it is logged once while the same failure goes on.
    fn look_again(&mut self) {
        let (sender, first) = mpsc::channel();
        let looked = self
            .source
            .watch(Box::new(move |update| {
                let _ = sender.send(update);
            }))
            .and_then(|_watch| first.recv().context("the watcher gave no snapshot")?);
        let failed = match looked {
            Ok(snapshot) => {
                if let Some(control) = lock(&self.shared.control).as_ref() {
                    let _ = control.send(Message::Update(Ok(snapshot)));
                }
                None
            }
            Err(error) => Some(format!("{error:#}")),
        };
        if let Some(why) = &failed
            && self.look_failed != failed
        {
            log::error!("cannot look up the default devices again: {why}");
        }
        self.look_failed = failed;
    }

    /// Sets the volume an unmute brings back; when it cannot, the slider and the volume before
    /// 0 show what they did before.
    fn restore_volume(&self, side: AudioSide, restore: Restore) -> Result<(), String> {
        self.source
            .set_volume(side, restore.volume)
            .map_err(|error| {
                *lock(&self.shared.volumes) = self.device_volumes.clone();
                if let Some((key, entry)) = restore.used {
                    lock(&self.shared.before_zero).insert(key, entry);
                }
                format!("cannot bring the volume back: {error:#}")
            })
    }

    /// Decision record: `docs/adr/0036-audio-shown-state.md`.
    fn read_balance(&self) {
        let balance = self.source.output_balance().unwrap_or_else(|error| {
            log::error!("cannot read the output balance: {error:#}");
            None
        });
        let mut state = lock(&self.shared.output_balance);
        if state.applied == state.asked {
            state.shown = balance.map(balance_from_platform);
        }
    }

    /// How starting a tap for `app` went.
    fn outcome(&self, app: &str) -> Result<(), NotPlanned> {
        if self.taps.contains_key(app) {
            return Ok(());
        }
        let shown = || {
            let errors = lock(&self.shared.errors);
            errors.get(app).map(|shown| shown.error.clone())
        };
        if let Some(error) = self.start_errors.get(app).cloned().or_else(shown) {
            return Err(NotPlanned::Tap(error));
        }
        if self.output.is_none() {
            return Err(NotPlanned::Other(
                match self.lookup_failed.get(&AudioSide::Output) {
                    Some(failed) => Refused::Logged(failed.to_string()),
                    None => Refused::Unlogged(TapError::NoOutputDevice.to_string()),
                },
            ));
        }
        Ok(())
    }

    /// Writes every tap's gain at the ramp's factor now; once the ramp has ended, stops the steps,
    /// and back at 1 the taps that only lowered an app go (or linger, see [`linger`]).
    fn step_duck(&mut self) {
        // Read before the writes, so an ended ramp's last write is at its end value.
        let now = Instant::now();
        let quiet = self.shared.duck_quiet(now);
        {
            let settings = lock(&self.shared.settings);
            for app in self.taps.keys() {
                self.shared.sync_gain(&settings, app);
            }
        }
        if quiet {
            self.duck_moving = false;
            if let Some(ramp) = *lock(&self.shared.ramp) {
                log::debug!("duck: settled at {:.2}", ramp.factor(now));
            }
            if !self.shared.ducked() {
                let before = self.taps.len();
                self.reconcile();
                log::debug!(
                    "duck: {} taps removed, {} linger",
                    before.saturating_sub(self.taps.len()),
                    self.lingering.len()
                );
            }
            self.shared.notify();
        }
    }

    /// Decision record: `docs/adr/0033-audio-level-meters.md`.
    /// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
    fn reconcile(&mut self) {
        let apps: BTreeMap<String, Vec<Pid>> = lock(&self.shared.rows)
            .iter()
            .filter(|row| self.shared.denial(row).is_none())
            .filter_map(|row| Some((row.key()?, row.pids.clone())))
            .collect();
        let now = Instant::now();
        let mut duck = self.shared.duck_at(now);
        let current = self.current_taps();
        let output = self.output.as_deref();
        let routes = self.routes();
        let master_only = self.shared.master_only(&apps, &routes);
        duck.elsewhere = apps
            .iter()
            .filter(|(app, _)| {
                duck.active || current.contains_key(*app) || master_only.contains(*app)
            })
            .filter(|(_, pids)| plays_elsewhere(&self.source.own_outputs(pids), output))
            .map(|(app, _)| app.clone())
            .collect();
        let mut settings = self.shared.effective_settings(&apps);
        let left_out: BTreeSet<String> = master_only
            .into_iter()
            .filter(|app| output.is_none() || duck.elsewhere.contains(app))
            .collect();
        settings.retain(|app, _| !left_out.contains(app));
        {
            // Left out, an app plays its setting untouched, so nothing waits for a tap.
            let settings = lock(&self.shared.settings);
            lock(&self.shared.previous).retain(|app, _| {
                let own = settings.get(app).copied().unwrap_or_default();
                !(duck.elsewhere.contains(app) && left_out.contains(app) && own.plays_default())
            });
        }
        *lock(&self.shared.master_left_out) = left_out;
        let playing: BTreeSet<String> = lock(&self.shared.rows)
            .iter()
            .filter(|row| row.playing)
            .filter_map(AppRow::key)
            .collect();
        track_quiet(&mut self.quiet_since, &apps, &playing, now);
        let mut blocked = waiting_targets(&self.failed, Instant::now());
        blocked.extend(self.refused.clone());
        let mut actions = plan(&apps, &settings, &routes, &current, &blocked, output, &duck);
        if self.source.tap_handover_gap() {
            let (elsewhere, quiet) = (&duck.elsewhere, &self.quiet_since);
            actions = linger(actions, &apps, &current, output, elsewhere, quiet, now);
        }
        self.lingering.clear();
        for action in actions {
            match action {
                Action::Gain { app, .. } => {
                    let settings = lock(&self.shared.settings);
                    self.shared.sync_gain(&settings, &app);
                }
                Action::Linger { app } => {
                    let settings = lock(&self.shared.settings);
                    self.shared.sync_gain(&settings, &app);
                    drop(settings);
                    self.lingering.insert(app);
                }
                Action::Destroy { app } => {
                    self.taps.remove(&app);
                    lock(&self.shared.meters).remove(&app);
                }
                Action::Rebuild {
                    app,
                    target,
                    duck_only,
                    ..
                } => self.rebuild(app, target, duck_only),
                Action::Create {
                    app,
                    target,
                    duck_only,
                    ..
                } => {
                    self.create(app, target, duck_only);
                }
            }
        }
        lock(&self.shared.duck_joined).retain(|app, _| self.taps.contains_key(app));
        let fresh_routes = self.routes();
        if fresh_routes != routes {
            self.reconcile();
            return;
        }
        let wanted = wanted_taps(
            &apps,
            &self.shared.effective_settings(&apps),
            &fresh_routes,
            &self.current_taps(),
            self.output.as_deref(),
            &duck,
        );
        keep_wanted(&mut self.failed, |app| {
            wanted.get(app).map(|wanted| &wanted.target)
        });
        let volume_apps: BTreeSet<String> = self.taps.keys().cloned().collect();
        self.reconcile_meters(&volume_apps);
        self.reconcile_levels();
    }

    /// Starts `app`'s tap again for `target`; the old one goes once the new one runs, or at
    /// once when it fails. So the app is never silent between them, and a failed new one leaves it
    /// on its normal output.
    fn rebuild(&mut self, app: String, target: TapTarget, duck_only: bool) {
        if !self.create(app.clone(), target, duck_only) {
            self.taps.remove(&app);
            lock(&self.shared.meters).remove(&app);
        }
    }

    /// Rebuilds each volume tap whose input starved ([`TapMeter::take_starved_run`]), at most once
    /// per [`STARVED_REBUILD_EVERY`] per app, at its current gain. Tells the listeners once when an
    /// app shows something else afterwards.
    fn heal_starved(&mut self, now: Instant) {
        self.starved_rebuilt
            .retain(|_, at| now.saturating_duration_since(*at) < STARVED_REBUILD_EVERY);
        let meters = lock(&self.shared.meters).clone();
        let starved: Vec<(String, TapTarget, Arc<TapMeter>)> = self
            .taps
            .iter()
            .filter_map(|(app, tap)| {
                let meter = meters.get(app)?;
                meter
                    .take_starved_run()
                    .then(|| (app.clone(), tap.target.clone(), meter.clone()))
            })
            .filter(|(app, ..)| !self.starved_rebuilt.contains_key(app))
            .collect();
        if starved.is_empty() {
            return;
        }
        let before = self.shown_apps();
        for (app, target, meter) in starved {
            log::info!("tap: {app}: input starved, rebuilding the tap");
            self.starved_rebuilt.insert(app.clone(), now);
            let duck_only = meter.level().relative && meter.equalizer().1.is_flat();
            self.rebuild(app, target, duck_only);
        }
        if self.shown_apps() != before {
            self.shared.notify();
        }
    }

    /// The apps as shown, without whether sound was measured: a new tap starts with none.
    fn shown_apps(&self) -> Vec<AudioApp> {
        let mut apps = self.shared.apps();
        for app in &mut apps {
            app.audible = app.audible.map(|_| false);
        }
        apps
    }

    /// When the first lingering tap is due to go (see [`linger_end`]).
    fn linger_end(&self) -> Option<Instant> {
        self.lingering
            .iter()
            .filter_map(|app| linger_end(self.quiet_since.get(app).copied()))
            .min()
    }

    /// The target of each volume tap now.
    fn current_taps(&self) -> BTreeMap<String, TapTarget> {
        self.taps
            .iter()
            .map(|(app, tap)| (app.clone(), tap.target.clone()))
            .collect()
    }

    /// The devices apps are routed to now (see [`active_routes`]).
    fn routes(&self) -> BTreeMap<String, String> {
        if !self.shared.offers(Capability::AppOutput) {
            return BTreeMap::new();
        }
        active_routes(
            &lock(&self.shared.routes).clone(),
            &lock(&self.shared.devices).clone(),
            self.output.as_deref(),
            &self.route_failed,
        )
    }

    /// Starts and stops the device levels of the sound panel (see [`plan_levels`]).
    fn reconcile_levels(&mut self) {
        let now = Instant::now();
        let wants = LevelWants {
            shown: self.shared.panel_shown(now),
            controls_open: self.shared.device_controls_shown(now),
            mic_on: self.shared.mic_listening(),
            output_level: self.shared.offers(Capability::OutputLevel),
            input_level: self.shared.offers(Capability::InputLevel),
        };
        let default_input = self.shared.default_input();
        let mic_regained = self.mic_refused_missing && !self.source.microphone().is_missing();
        for action in plan_device_levels(
            wants,
            self.output.as_deref(),
            default_input.as_deref(),
            &self.levels,
            mic_regained,
        ) {
            match action {
                LevelAction::Stop(side) => {
                    if side == AudioSide::Input {
                        self.mic_refused_missing = false;
                    }
                    self.levels.remove(&side);
                    lock(&self.shared.device_meters).remove(&side);
                    lock(&self.shared.device_errors).remove(&side);
                }
                LevelAction::Start(side, device) => {
                    let started = self.source.start_level(side);
                    let failure = started.as_ref().err().cloned();
                    let level = started
                        .map_err(|error| level_reason(side, error, self.source.microphone()));
                    if side == AudioSide::Input {
                        self.mic_refused_missing =
                            matches!(level, Err(TapError::NoMicrophoneAccess))
                                && self.source.microphone().is_missing();
                    }
                    match &level {
                        Ok(level) => {
                            lock(&self.shared.device_meters).insert(side, level.meter());
                            lock(&self.shared.device_errors).remove(&side);
                        }
                        Err(error) => {
                            let polled = *error == TapError::MicrophoneAccessPending
                                && matches!(
                                    self.levels.get(&side),
                                    Some((_, Err(TapError::MicrophoneAccessPending)))
                                );
                            if !polled {
                                let detail = failure
                                    .filter(|failure| failure != error)
                                    .map(|failure| format!("; {failure}"))
                                    .unwrap_or_default();
                                log::warn!(
                                    "no {side:?} level on the default device: {error}{detail}"
                                );
                            }
                            lock(&self.shared.device_errors).insert(side, error.clone());
                        }
                    }
                    self.levels.insert(side, (device, level));
                }
            }
        }
    }

    /// Starts and stops passive meters. `volume_apps` have (or are about to get) a volume tap.
    ///
    /// Decision record: `docs/adr/0033-audio-level-meters.md`.
    fn reconcile_meters(&mut self, volume_apps: &BTreeSet<String>) {
        let now = Instant::now();
        let metering = self.shared.metering(now);
        let playing: BTreeMap<String, Vec<Pid>> = lock(&self.shared.rows)
            .iter()
            .filter(|row| row.playing && self.shared.denial(row).is_none())
            .filter_map(|row| Some((row.key()?, row.pids.clone())))
            .collect();
        let current: BTreeMap<String, TapTarget> = self
            .meter_taps
            .iter()
            .map(|(app, tap)| (app.clone(), tap.target.clone()))
            .collect();
        for action in plan_meters(
            &playing,
            volume_apps,
            &current,
            &waiting_targets(&self.meter_failed, now),
            metering,
            self.output.as_deref(),
        ) {
            match action {
                MeterAction::Destroy { app } => {
                    if debug_meter() {
                        log::info!("meter: stop {app}");
                    }
                    self.meter_taps.remove(&app);
                    lock(&self.shared.passive).remove(&app);
                }
                MeterAction::Create { app, target } => {
                    let started = Instant::now();
                    let result = self.source.start_meter(&target.pids);
                    if debug_meter() {
                        let outcome = result.as_ref().err().map_or("ok".into(), |e| e.to_string());
                        log::info!(
                            "meter: start {app} on {:?} in {:?}: {outcome}",
                            target.pids,
                            started.elapsed()
                        );
                    }
                    match result {
                        Ok(tap) => {
                            lock(&self.shared.passive).insert(app.clone(), tap.meter());
                            self.meter_failed.remove(&app);
                            self.meter_taps.insert(app, ActiveTap { _tap: tap, target });
                        }
                        Err(error) => {
                            let previous = self.meter_failed.get(&app);
                            let failed = record_failure(previous, target, &error, Instant::now());
                            log::warn!("no level meter for {app} ({error}); {}", failed.next_try());
                            self.meter_failed.insert(app, failed);
                        }
                    }
                }
            }
        }
        // Also clears them all once the mixer closes, so its next opening tries them again.
        let wanted = wanted_meters(&playing, volume_apps, metering, self.output.as_deref());
        keep_wanted(&mut self.meter_failed, |app| wanted.get(app));
    }

    /// Lets the next plan try every tap of `app` again.
    fn forget_failures(&mut self, app: &str) {
        self.failed.remove(app);
        self.refused.remove(app);
        self.route_failed.remove(app);
        self.route_attempts.remove(app);
    }

    /// The apps shown as refused, also those without an entry in `refused`: one whose change was
    /// put back needs no tap, and a refused route ends in `route_failed`. Not one whose route is
    /// about to get its second try, which decides whether it falls back to the default.
    fn refused_apps(&self) -> Vec<String> {
        lock(&self.shared.errors)
            .iter()
            .filter(|(_, shown)| matches!(shown.error, TapError::Refused { .. }))
            .map(|(app, _)| app.clone())
            .filter(|app| {
                let failed = self.failed.get(app);
                !failed.is_some_and(|failed| failed.target.routed)
            })
            .collect()
    }

    /// The processes of one of the [`Self::refused_apps`] that is there now.
    fn refused_pids(&self) -> Option<Vec<Pid>> {
        let refused = self.refused_apps();
        lock(&self.shared.rows)
            .iter()
            .find(|row| row.key().is_some_and(|key| refused.contains(&key)))
            .map(|row| row.pids.clone())
    }

    /// Tries a meter on one refused app: one that starts shows audio capture is allowed
    /// now, so the refusals are dropped (their notice clears) and the wanted taps start. A
    /// meter leaves the app's sound alone, where a volume tap would hand it over twice.
    fn try_refused(&mut self) {
        let Some(pids) = self.refused_pids() else {
            return;
        };
        if self.source.start_meter(&pids).is_err() {
            return;
        }
        let refused = self.refused_apps();
        for app in &refused {
            self.forget_failures(app);
        }
        self.shared.forget_errors(&refused);
        self.reconcile();
    }

    /// Starts the tap of `app`; true when it runs. One that keeps the app's own volume is relative
    /// from the start (see [`Shared::sync_gain`]). A `duck_only` tap that fails is retried with a
    /// backoff but shows no error: the user changed nothing.
    ///
    /// Decision record: `docs/adr/0029-audio-command-answers.md`.
    /// Decision record: `docs/adr/0030-audio-ducking-fades.md`.
    /// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
    fn create(&mut self, app: String, target: TapTarget, duck_only: bool) -> bool {
        let routed = target.routed;
        let joins = duck_only
            && !self.taps.contains_key(&app)
            && !self.shared.duck_waiting()
            && !lock(&self.shared.duck_joined).contains_key(&app);
        let setting = {
            let settings = lock(&self.shared.settings);
            let setting = settings.get(&app).copied().unwrap_or_default();
            self.shared.as_played(setting)
        };
        let gain = if joins {
            Setting::default().gain()
        } else {
            self.shared.gain_now(&app, &setting)
        };
        let equalizer = setting.equalizer_curve();
        let level = TapGain {
            gain,
            relative: duck_only || (setting.keeps_own_volume() && !routed),
            balance: setting.balance_factor(),
        };
        let started = self
            .source
            .start_tap(&target.pids, level, equalizer, &target.output);
        match started {
            Ok(tap) => {
                if duck_only && let Some(began) = self.duck_began {
                    log::debug!(
                        "duck: a tap is ready {} ms after the duck",
                        began.elapsed().as_millis()
                    );
                }
                if joins {
                    lock(&self.shared.duck_joined).insert(app.clone(), Instant::now());
                    self.duck_moving = true;
                }
                {
                    let settings = lock(&self.shared.settings);
                    let mut routed_taps = lock(&self.shared.routed_taps);
                    if routed {
                        routed_taps.insert(app.clone());
                    } else {
                        routed_taps.remove(&app);
                    }
                    drop(routed_taps);
                    lock(&self.shared.meters).insert(app.clone(), tap.meter());
                    self.shared.sync_gain(&settings, &app);
                    lock(&self.shared.previous).remove(&app);
                }
                lock(&self.shared.errors).remove(&app);
                self.failed.remove(&app);
                self.refused.remove(&app);
                self.route_attempts.remove(&app);
                self.taps.insert(app, ActiveTap { _tap: tap, target });
                true
            }
            Err(error) if duck_only => {
                let failed = record_failure(self.failed.get(&app), target, &error, Instant::now());
                log::warn!("cannot lower {app} ({error}); {}", failed.next_try());
                self.failed.insert(app, failed);
                false
            }
            Err(error) if routed => {
                let attempts = self.route_attempts.entry(app.clone()).or_insert(0);
                *attempts += 1;
                log::warn!("{app} cannot play on its chosen device ({error})");
                if *attempts >= 2 || remedy(&error) == Remedy::Nothing {
                    self.route_failed.insert(app.clone(), target.output.clone());
                } else {
                    let previous = self.failed.get(&app);
                    let failed = record_failure(previous, target.clone(), &error, Instant::now());
                    self.failed.insert(app.clone(), failed);
                }
                self.start_errors.insert(app.clone(), error.clone());
                self.shared.show_error(app, error, false);
                false
            }
            Err(error) => {
                let heals = can_heal(&error);
                if heals {
                    let previous = self.failed.get(&app);
                    let failed = record_failure(previous, target.clone(), &error, Instant::now());
                    log::warn!(
                        "no volume control for {app} ({error}); {}",
                        failed.next_try()
                    );
                    self.failed.insert(app.clone(), failed);
                } else {
                    log::error!("no volume control for {app}: {error}");
                    self.refused.insert(app.clone(), target.clone());
                }
                let undid_change = {
                    let mut settings = lock(&self.shared.settings);
                    let previous = lock(&self.shared.previous).remove(&app);
                    let undid_change = previous.is_some();
                    match previous {
                        Some(previous) if previous.is_default() => {
                            settings.remove(&app);
                        }
                        Some(previous) => {
                            settings.insert(app.clone(), previous);
                        }
                        None => {}
                    }
                    if undid_change {
                        self.shared.show_error(app.clone(), error.clone(), true);
                    }
                    undid_change
                };
                self.shared.save();
                if !undid_change {
                    // After the slow save: the next message may drop it at once.
                    self.shared.show_error(app.clone(), error.clone(), false);
                }
                self.start_errors.insert(app, error);
                false
            }
        }
    }
}
