//! The plain parts of per-app volume on Windows: the session volume a gain asks for, the factor
//! a boosted app's captured sound is played back with, the processes a process loopback must
//! capture, when a capture runs only for the spectrum, and the list of changed sessions kept
//! for a crash. Plain Rust, so it builds and is
//! tested on every OS; `audio` and `audio_boost` talk to Core Audio.
//!
//! Up to 100 % an app's volume is its session volume (`ISimpleAudioVolume`), with no delay.
//! Above 100 % its session is made almost silent (`QUIET`), its sound is captured with a process
//! loopback (which follows the session volume) and played again × gain / session volume.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::audio_model::{ChannelSide, SESSION_ACTIVE, channel_side};
use crate::ChannelGains;

/// The session volume of a boosted app (-60 dB): its own sound is inaudible, and the captured
/// copy keeps its full float precision when it is multiplied back.
pub const QUIET: f32 = 0.001;

/// A captured block whose peak is above this many times the session volume it was meant to be
/// captured at is not played: the session is not at that volume (it is still being lowered,
/// or someone raised it), and multiplying it back would blast.
pub const GUARD: f32 = 4.0;

/// The first Windows build with process loopback capture (Windows Server 2022, Windows 11).
pub const LOOPBACK_BUILD: u32 = 20348;

/// Whether Windows build `build` (`None`: unknown) captures one process's sound.
pub fn has_process_loopback(build: Option<u32>) -> bool {
    build.is_some_and(|build| build >= LOOPBACK_BUILD)
}

/// Whether `gain` plays through a boost: above 1, where the boost works.
pub fn boosted(gain: f32, can_boost: bool) -> bool {
    can_boost && gain > 1.0
}

/// The session's master volume for `gain`: `QUIET` while boosted, else `gain` within 0..=1.
pub fn session_volume(gain: f32, boosted: bool) -> f32 {
    if boosted {
        QUIET
    } else {
        crate::clamp_volume(gain)
    }
}

/// The master volume a held session gets for `gain`: `None` (it keeps what it had before
/// Toolcrab) while boosted and the session does not play (`active`), as Windows saves an idle
/// session's volume for the app's next run, and a lowered one would start near silent.
pub fn held_volume(gain: f32, boosted: bool, active: bool) -> Option<f32> {
    (!boosted || active).then(|| session_volume(gain, boosted))
}

/// Whether a session going to `state` hushes the boosted copies: one Toolcrab holds lowered
/// (`boosted`) starts playing at the volume it had before, until the worker lowers it again.
pub fn state_hushes(boosted: bool, state: i32) -> bool {
    boosted && state == SESSION_ACTIVE
}

/// The volumes of a session's `count` channels for `balance` (-1 full left ..= 1 full right):
/// the side the balance moves away from fades, the centre and the LFE keep the quieter side's.
pub fn channel_volumes(count: usize, balance: f32) -> Vec<f32> {
    let gains = ChannelGains::new(1.0, balance, count);
    (0..count)
        .map(|index| match channel_side(index, count) {
            Some(ChannelSide::Left) => gains.left,
            Some(ChannelSide::Right) => gains.right,
            None => gains.left.min(gains.right),
        })
        .collect()
}

/// The factor a captured block is played back with: `gain` over the session volume it was
/// captured at. 0 (silence) when that volume is not above 0, or when the block's `peak` is too
/// loud for it (see `GUARD`).
pub fn replay_factor(gain: f32, session: f32, peak: f32) -> f32 {
    if session.is_nan() || session <= 0.0 || !gain.is_finite() || peak > session * GUARD {
        return 0.0;
    }
    gain.max(0.0) / session
}

/// A session meter's `peak` as the app's own level and as what is heard, for a session at
/// `volume`; `after_volume` when the meter reads the sound after the session volume.
pub fn meter_peaks(peak: f32, volume: f32, after_volume: bool) -> (f32, f32) {
    if after_volume {
        let own = if volume > 0.0 { peak / volume } else { 0.0 };
        (own, peak)
    } else {
        (peak, peak * volume.max(0.0))
    }
}

/// How many parents up a pid's ancestry is followed (a reused pid can make a loop).
const MAX_DEPTH: usize = 64;

/// Whether `ancestor` is `pid` or one of its parents.
fn descends(pid: u32, ancestor: u32, parent: &impl Fn(u32) -> Option<u32>) -> bool {
    let mut at = pid;
    for _ in 0..MAX_DEPTH {
        if at == ancestor {
            return true;
        }
        match parent(at) {
            Some(up) if up != 0 && up != at => at = up,
            _ => return false,
        }
    }
    false
}

/// The processes whose loopback (each with its process tree) captures `pids` once: those with
/// no ancestor among `pids`, in order. An error (the step that cannot be done) when `own`
/// (Toolcrab) is in one of their trees, as its own playback would be captured and boosted
/// again, or when a process of `playing` (those with an audio session) that is not in `pids`
/// is: its sound would be captured at full volume and multiplied.
pub fn loopback_roots(
    pids: &[u32],
    playing: &[u32],
    parent: impl Fn(u32) -> Option<u32>,
    own: u32,
) -> Result<Vec<u32>, &'static str> {
    let mut roots: Vec<u32> = Vec::new();
    for &pid in pids {
        let covered = pids
            .iter()
            .any(|&other| other != pid && pid != 0 && descends(pid, other, &parent));
        if pid != 0 && !covered && !roots.contains(&pid) {
            roots.push(pid);
        }
    }
    let in_tree = |pid: u32| roots.iter().any(|&root| descends(pid, root, &parent));
    if in_tree(own) {
        return Err("boost an app that started Toolcrab");
    }
    if playing
        .iter()
        .any(|&pid| pid != 0 && !pids.contains(&pid) && in_tree(pid))
    {
        return Err("boost an app whose child process plays on its own");
    }
    Ok(roots)
}

/// The one endpoint all of `endpoints` (those of the sessions a boost lowers) are on; `None`
/// when there are none or more than one.
pub fn one_endpoint<'a>(endpoints: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut endpoints = endpoints.into_iter();
    let first = endpoints.next()?;
    endpoints.all(|endpoint| endpoint == first).then_some(first)
}

/// The worker's side of a hush (the boosted copies silent after a change Toolcrab did not
/// make): it ends `settle` after the volumes were applied again following the last hush.
#[derive(Debug, Default, PartialEq)]
pub struct CatchUp {
    hushed: bool,
    applied: Option<Instant>,
}

impl CatchUp {
    /// A hush was taken: the copies stay silent until the volumes are applied again.
    pub fn hushed(&mut self) {
        self.hushed = true;
        self.applied = None;
    }

    /// The volumes were applied at `now`.
    pub fn applied(&mut self, now: Instant) {
        if self.hushed && self.applied.is_none() {
            self.applied = Some(now);
        }
    }

    /// True once, when the copies may play again at `now`.
    pub fn over(&mut self, now: Instant, settle: Duration) -> bool {
        let over = self.hushed
            && self
                .applied
                .is_some_and(|at| now.saturating_duration_since(at) >= settle);
        if over {
            *self = Self::default();
        }
        over
    }
}

/// How long a capture for the spectrum outlives the last sample request, so it does not stop
/// and start again between two reads of the UI.
pub const SAMPLES_GRACE: Duration = Duration::from_secs(1);
/// How long a capture for the spectrum that failed to start waits before the next try.
pub const SAMPLES_RETRY: Duration = Duration::from_secs(5);

/// Whether a hold that is not boosted runs a capture that only feeds the spectrum, at `now`:
/// samples are asked for until `until` (one `running` keeps going `SAMPLES_GRACE` longer),
/// `can_capture` (process loopback, sessions to capture), and the last failed start (`failed`)
/// is `SAMPLES_RETRY` ago.
pub fn sample_capture(
    running: bool,
    until: Option<Instant>,
    now: Instant,
    can_capture: bool,
    failed: Option<Instant>,
) -> bool {
    let grace = if running {
        SAMPLES_GRACE
    } else {
        Duration::ZERO
    };
    let retry_wait =
        !running && failed.is_some_and(|at| now.saturating_duration_since(at) < SAMPLES_RETRY);
    can_capture && !retry_wait && until.is_some_and(|until| now < until + grace)
}

/// Whether a new session of process `pid` (`None`: unknown) hushes the boosted copies: every
/// one but Toolcrab's (`own`), whose new sessions are the copies themselves.
pub fn new_session_hushes(pid: Option<u32>, own: u32) -> bool {
    pid != Some(own)
}

/// What a session had before Toolcrab changed it.
#[derive(Debug, Clone, PartialEq)]
pub struct Original {
    /// The master volume, 0..=1.
    pub volume: f32,
    /// The channel volumes, 0..=1 each; empty when they could not be read.
    pub channels: Vec<f32>,
}

/// The sessions Toolcrab changed, by session identifier (`GetSessionIdentifier`: the app and
/// the device, the same across runs), with what each had first. Kept in a file while not
/// empty, so a crash leaves the list for the next start.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ledger(BTreeMap<String, Original>);

impl Ledger {
    /// The list in `text`; entries that do not read are left out, a text that is no list is
    /// an empty list.
    pub fn decode(text: &str) -> Self {
        let level = |value: &Value| -> Option<f32> {
            let level = value.as_f64()? as f32;
            (0.0..=1.0).contains(&level).then_some(level)
        };
        let entries = serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|value| value.get("sessions")?.as_array().cloned())
            .unwrap_or_default();
        Self(
            entries
                .iter()
                .filter_map(|entry| {
                    let id = entry.get("id")?.as_str()?.to_owned();
                    let channels = match entry.get("channels") {
                        Some(Value::Array(channels)) => {
                            channels.iter().map(level).collect::<Option<Vec<f32>>>()?
                        }
                        _ => Vec::new(),
                    };
                    let original = Original {
                        volume: level(entry.get("volume")?)?,
                        channels,
                    };
                    (!id.is_empty()).then_some((id, original))
                })
                .collect(),
        )
    }

    pub fn encode(&self) -> String {
        let sessions: Vec<Value> = self
            .0
            .iter()
            .map(|(id, original)| {
                json!({ "id": id, "volume": original.volume, "channels": original.channels })
            })
            .collect();
        json!({ "sessions": sessions }).to_string()
    }

    pub fn get(&self, id: &str) -> Option<&Original> {
        self.0.get(id)
    }

    /// Lists `id` with `original` unless it is listed already (the first original stays);
    /// true when the list changed.
    pub fn note(&mut self, id: &str, original: Original) -> bool {
        if self.0.contains_key(id) {
            return false;
        }
        self.0.insert(id.to_owned(), original);
        true
    }

    /// True when `id` was listed.
    pub fn remove(&mut self, id: &str) -> bool {
        self.0.remove(id).is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn ids(&self) -> Vec<String> {
        self.0.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn process_loopback_starts_with_build_20348() {
        assert!(!has_process_loopback(None));
        assert!(!has_process_loopback(Some(19045)), "Windows 10 22H2");
        assert!(!has_process_loopback(Some(20347)));
        assert!(has_process_loopback(Some(20348)));
        assert!(has_process_loopback(Some(26100)), "Windows 11 24H2");
    }

    #[test]
    fn only_a_gain_above_one_boosts_and_only_where_it_can() {
        assert!(boosted(1.01, true));
        assert!(boosted(2.0, true));
        assert!(!boosted(1.0, true), "100 % plays directly");
        assert!(!boosted(0.5, true));
        assert!(!boosted(2.0, false), "no loopback: no boost");
        assert!(!boosted(f32::NAN, true));
    }

    #[test]
    fn the_session_volume_is_the_gain_up_to_one_and_quiet_while_boosted() {
        assert_eq!(session_volume(0.25, false), 0.25);
        assert_eq!(session_volume(1.0, false), 1.0);
        assert_eq!(session_volume(0.0, false), 0.0, "muted");
        assert_eq!(
            session_volume(1.7, false),
            1.0,
            "a gain above one without a boost"
        );
        assert_eq!(session_volume(f32::NAN, false), 0.0);
        assert_eq!(session_volume(-1.0, false), 0.0);
        assert_eq!(session_volume(1.7, true), QUIET);
    }

    #[test]
    fn a_boosted_session_that_does_not_play_keeps_its_own_volume() {
        assert_eq!(held_volume(1.5, true, true), Some(QUIET));
        assert_eq!(
            held_volume(1.5, true, false),
            None,
            "idle: Windows saves it"
        );
        assert_eq!(held_volume(0.4, false, false), Some(0.4), "not boosted");
        assert_eq!(held_volume(0.4, false, true), Some(0.4));
    }

    #[test]
    fn only_a_boosted_session_that_starts_playing_hushes() {
        assert!(state_hushes(true, SESSION_ACTIVE));
        assert!(!state_hushes(true, 0), "goes idle");
        assert!(!state_hushes(true, 2), "expires");
        assert!(
            !state_hushes(false, SESSION_ACTIVE),
            "not lowered by Toolcrab"
        );
    }

    #[test]
    fn channel_volumes_fade_the_far_side_and_keep_the_centre_at_the_quieter_side() {
        assert_eq!(channel_volumes(2, 0.0), [1.0, 1.0]);
        assert_eq!(channel_volumes(2, 1.0), [0.0, 1.0]);
        assert_eq!(channel_volumes(2, -0.5), [1.0, 0.5]);
        assert_eq!(channel_volumes(1, 1.0), [1.0], "mono has no balance");
        assert!(channel_volumes(0, 0.3).is_empty());
        assert_eq!(
            channel_volumes(6, 0.5),
            [0.5, 1.0, 0.5, 0.5, 0.5, 1.0],
            "5.1: centre and LFE at the quieter side"
        );
        assert_eq!(channel_volumes(2, f32::NAN), [1.0, 1.0]);
    }

    #[test]
    fn the_replay_factor_undoes_the_session_volume_and_adds_the_gain() {
        assert!((replay_factor(1.5, QUIET, 0.0008) - 1500.0).abs() < 1e-2);
        assert!((replay_factor(2.0, 0.5, 0.4) - 4.0).abs() < 1e-6);
        assert_eq!(replay_factor(1.5, 0.0, 0.0), 0.0, "a silent session");
        assert_eq!(replay_factor(1.5, f32::NAN, 0.0), 0.0);
        assert_eq!(replay_factor(f32::NAN, QUIET, 0.0), 0.0);
        assert_eq!(replay_factor(-1.0, QUIET, 0.0), 0.0);
    }

    #[test]
    fn a_block_too_loud_for_the_quiet_session_is_not_played() {
        assert!(
            replay_factor(2.0, QUIET, QUIET * GUARD) > 0.0,
            "at the guard"
        );
        assert_eq!(
            replay_factor(2.0, QUIET, QUIET * GUARD * 1.01),
            0.0,
            "captured before the session was lowered"
        );
        assert_eq!(replay_factor(2.0, QUIET, 0.5), 0.0, "someone raised it");
    }

    #[test]
    fn a_session_meter_gives_the_own_and_the_heard_level() {
        assert_eq!(meter_peaks(0.2, 0.5, true), (0.4, 0.2));
        assert_eq!(meter_peaks(0.2, 0.5, false), (0.2, 0.1));
        assert_eq!(meter_peaks(0.3, 1.0, true), (0.3, 0.3));
        assert_eq!(meter_peaks(0.0, 0.0, true), (0.0, 0.0), "a silent session");
        assert_eq!(meter_peaks(0.3, 0.0, false), (0.3, 0.0));
    }

    fn tree(pairs: &[(u32, u32)]) -> impl Fn(u32) -> Option<u32> {
        let map: HashMap<u32, u32> = pairs.iter().copied().collect();
        move |pid| map.get(&pid).copied()
    }

    #[test]
    fn a_loopback_runs_on_each_process_whose_parent_is_not_listed() {
        // explorer 1 → browser 10 → audio helper 11, renderer 12; player 20 on its own.
        let parent = tree(&[(10, 1), (11, 10), (12, 10), (20, 1), (99, 1)]);
        assert_eq!(
            loopback_roots(&[11, 10, 12], &[], &parent, 99),
            Ok(vec![10]),
            "the tree of the browser covers its helpers"
        );
        assert_eq!(
            loopback_roots(&[11, 12], &[], &parent, 99),
            Ok(vec![11, 12]),
            "siblings each need their own"
        );
        assert_eq!(
            loopback_roots(&[20, 11], &[], &parent, 99),
            Ok(vec![20, 11])
        );
        assert_eq!(loopback_roots(&[20, 20], &[], &parent, 99), Ok(vec![20]));
        assert_eq!(loopback_roots(&[], &[], &parent, 99), Ok(vec![]));
        assert_eq!(loopback_roots(&[0, 20], &[], &parent, 99), Ok(vec![20]));
    }

    #[test]
    fn no_loopback_where_toolcrab_would_capture_itself() {
        // explorer 1 started Toolcrab 50; the browser 10 started a Toolcrab 60 too.
        let parent = tree(&[(50, 1), (10, 1), (60, 10)]);
        let toolcrab = Err("boost an app that started Toolcrab");
        assert_eq!(
            loopback_roots(&[1], &[], &parent, 50),
            toolcrab,
            "its parent"
        );
        assert_eq!(loopback_roots(&[50], &[], &parent, 50), toolcrab, "itself");
        assert_eq!(loopback_roots(&[10], &[], &parent, 60), toolcrab);
        assert_eq!(loopback_roots(&[10], &[], &parent, 50), Ok(vec![10]));
    }

    #[test]
    fn no_loopback_where_the_tree_holds_another_playing_process() {
        // launcher 10 → game 11 → its helper 12; player 20 on its own; system sounds 0.
        let parent = tree(&[(10, 1), (11, 10), (12, 11), (20, 1)]);
        let child = Err("boost an app whose child process plays on its own");
        assert_eq!(
            loopback_roots(&[10], &[10, 11, 20, 0], &parent, 99),
            child,
            "the game is not part of the launcher's hold"
        );
        assert_eq!(loopback_roots(&[10], &[10, 12], &parent, 99), child);
        assert_eq!(
            loopback_roots(&[10, 11], &[10, 11, 20, 0], &parent, 99),
            Ok(vec![10]),
            "held together"
        );
        assert_eq!(
            loopback_roots(&[11], &[10, 11, 20], &parent, 99),
            Ok(vec![11]),
            "a parent is not in the tree"
        );
        assert_eq!(
            loopback_roots(&[10], &[10, 20], &parent, 99),
            Ok(vec![10]),
            "once the game is gone"
        );
    }

    #[test]
    fn a_parent_loop_ends() {
        let parent = tree(&[(5, 6), (6, 5)]);
        assert_eq!(loopback_roots(&[5], &[], &parent, 7), Ok(vec![5]));
        assert_eq!(loopback_roots(&[5, 6], &[], &parent, 7), Ok(vec![]));
        assert_eq!(
            loopback_roots(&[5], &[6], &parent, 7),
            Err("boost an app whose child process plays on its own")
        );
    }

    #[test]
    fn a_boost_plays_only_where_all_its_sessions_are() {
        assert_eq!(one_endpoint(["speakers", "speakers"]), Some("speakers"));
        assert_eq!(one_endpoint(["headset"]), Some("headset"));
        assert_eq!(one_endpoint(["speakers", "headset"]), None);
        assert_eq!(one_endpoint([]), None);
    }

    #[test]
    fn a_hush_ends_only_a_settle_after_the_volumes_were_applied_again() {
        let settle = Duration::from_millis(60);
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut catch_up = CatchUp::default();
        assert!(!catch_up.over(at(0), settle), "no hush");
        catch_up.applied(at(0));
        assert!(!catch_up.over(at(100), settle), "applied without a hush");

        catch_up.hushed();
        assert!(!catch_up.over(at(500), settle), "not applied yet");
        catch_up.applied(at(500));
        catch_up.applied(at(540));
        assert!(!catch_up.over(at(559), settle));
        assert!(catch_up.over(at(560), settle), "from the first apply");
        assert!(!catch_up.over(at(600), settle), "once");

        catch_up.hushed();
        catch_up.applied(at(700));
        catch_up.hushed();
        assert!(
            !catch_up.over(at(800), settle),
            "a newer hush waits for its own apply"
        );
        catch_up.applied(at(800));
        assert!(catch_up.over(at(860), settle));
    }

    #[test]
    fn a_spectrum_capture_runs_while_samples_are_asked_for_and_a_grace_longer() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let until = Some(at(600));
        assert!(sample_capture(false, until, at(0), true, None));
        assert!(
            !sample_capture(false, None, at(0), true, None),
            "never asked"
        );
        assert!(
            !sample_capture(false, until, at(0), false, None),
            "no loopback"
        );
        assert!(
            !sample_capture(false, until, at(700), true, None),
            "not started once the request ran out"
        );
        assert!(sample_capture(true, until, at(1599), true, None), "grace");
        assert!(!sample_capture(true, until, at(1600), true, None));
        assert!(!sample_capture(true, until, at(0), false, None));
    }

    #[test]
    fn a_failed_spectrum_capture_waits_before_the_next_try() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let until = Some(at(10_000));
        assert!(!sample_capture(false, until, at(4_999), true, Some(at(0))));
        assert!(sample_capture(false, until, at(5_000), true, Some(at(0))));
        assert!(
            sample_capture(true, until, at(100), true, Some(at(0))),
            "a running one is not stopped"
        );
    }

    #[test]
    fn only_a_new_session_of_another_process_hushes() {
        assert!(!new_session_hushes(Some(50), 50), "Toolcrab's own copy");
        assert!(new_session_hushes(Some(60), 50));
        assert!(new_session_hushes(Some(0), 50), "system sounds");
        assert!(new_session_hushes(None, 50), "unknown");
    }

    fn original(volume: f32, channels: &[f32]) -> Original {
        Original {
            volume,
            channels: channels.to_vec(),
        }
    }

    #[test]
    fn the_ledger_keeps_the_first_original_and_reads_back_what_it_wrote() {
        let mut ledger = Ledger::default();
        assert!(ledger.is_empty());
        assert!(ledger.note("a", original(0.8, &[1.0, 0.5])));
        assert!(
            !ledger.note("a", original(QUIET, &[1.0, 1.0])),
            "a lowered volume never replaces the original"
        );
        assert!(ledger.note("b|{x}", original(1.0, &[])));
        assert_eq!(ledger.get("a"), Some(&original(0.8, &[1.0, 0.5])));
        assert_eq!(Ledger::decode(&ledger.encode()), ledger);
        assert_eq!(ledger.ids(), ["a", "b|{x}"]);
        assert!(ledger.remove("a"));
        assert!(!ledger.remove("a"));
        assert_eq!(ledger.ids(), ["b|{x}"]);
    }

    #[test]
    fn a_broken_ledger_reads_as_empty_and_bad_entries_are_skipped() {
        for text in ["", "not json", "[]", "{}", r#"{"sessions": 3}"#] {
            assert!(Ledger::decode(text).is_empty(), "{text}");
        }
        let text = r#"{"sessions": [
            {"id": "ok", "volume": 0.5, "channels": [1, 0.25]},
            {"id": "", "volume": 0.5},
            {"id": "loud", "volume": 1.5},
            {"id": "nan", "volume": "x"},
            {"id": "badchannel", "volume": 0.5, "channels": [2]},
            {"volume": 0.5},
            {"id": "nochannels", "volume": 1}
        ]}"#;
        let ledger = Ledger::decode(text);
        assert_eq!(ledger.ids(), ["nochannels", "ok"]);
        assert_eq!(ledger.get("ok"), Some(&original(0.5, &[1.0, 0.25])));
        assert_eq!(ledger.get("nochannels"), Some(&original(1.0, &[])));
    }
}
