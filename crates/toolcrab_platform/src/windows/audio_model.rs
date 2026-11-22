//! The plain parts of Windows sound: the icon of an endpoint's form factor, the balance of an
//! endpoint's channel volumes, the snapshot built from device and session records, and when a
//! burst of change notifications is pushed. Plain Rust, so it builds and is tested on every OS;
//! `audio` reads the records through the Core Audio APIs.

use std::collections::BTreeMap;
use std::time::Instant;

use crate::{AudioProcess, AudioSnapshot, MAX_MERGE, MERGE_WINDOW, OutputDevice, Pid, Transport};

/// `EndpointFormFactor` numbers (`PKEY_AudioEndpoint_FormFactor`).
pub const SPEAKERS: u32 = 1;
pub const HEADPHONES: u32 = 3;
pub const HEADSET: u32 = 5;
pub const HANDSET: u32 = 6;
pub const DIGITAL_AUDIO_DISPLAY_DEVICE: u32 = 9;

/// `AudioSessionState` numbers.
pub const SESSION_ACTIVE: i32 = 1;
pub const SESSION_EXPIRED: i32 = 2;

/// The icon of an endpoint by its form factor (`None`: the property is missing).
pub fn transport(form_factor: Option<u32>) -> Transport {
    match form_factor {
        Some(SPEAKERS) => Transport::BuiltInSpeakers,
        Some(HEADPHONES | HEADSET | HANDSET) => Transport::Headphones,
        Some(DIGITAL_AUDIO_DISPLAY_DEVICE) => Transport::Display,
        _ => Transport::Other,
    }
}

/// Which side a channel plays on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelSide {
    Left,
    Right,
}

/// The side of channel `index` of `count`, in the usual speaker order (front left, front
/// right, front centre, LFE, then pairs of left and right); quadraphonic is two pairs. `None`
/// for the centre, the LFE and a mono channel.
pub fn channel_side(index: usize, count: usize) -> Option<ChannelSide> {
    if count < 2 || index >= count || (count != 4 && (index == 2 || index == 3)) {
        return None;
    }
    Some(if index.is_multiple_of(2) {
        ChannelSide::Left
    } else {
        ChannelSide::Right
    })
}

/// The mean level of the left and of the right channels; `None` without a channel on each side.
fn sides(channels: &[f32]) -> Option<(f64, f64)> {
    let mean = |wanted: ChannelSide| {
        let levels: Vec<f64> = channels
            .iter()
            .enumerate()
            .filter(|(index, _)| channel_side(*index, channels.len()) == Some(wanted))
            .map(|(_, level)| f64::from(*level))
            .collect();
        (!levels.is_empty()).then(|| levels.iter().sum::<f64>() / levels.len() as f64)
    };
    Some((mean(ChannelSide::Left)?, mean(ChannelSide::Right)?))
}

/// The balance (0 full left, 0.5 the centre, 1 full right) of an endpoint's channel scalars;
/// `None` with fewer than two channels.
pub fn balance(channels: &[f32]) -> Option<f32> {
    let (left, right) = sides(channels)?;
    Some(crate::balance_of_sides(left, right))
}

/// The channel scalars, in order, that give `balance` (clamped to 0..=1) and keep the louder
/// side's level; the centre and the LFE keep theirs. `None` with fewer than two channels.
pub fn with_balance(channels: &[f32], balance: f32) -> Option<Vec<f32>> {
    let (left, right) = sides(channels)?;
    let (new_left, new_right) = crate::sides_with_balance(left, right, balance);
    let scale = |level: f32, mean: f64, target: f64| {
        let scaled = if mean == 0.0 {
            target
        } else {
            f64::from(level) * target / mean
        };
        crate::clamp_volume(scaled as f32)
    };
    Some(
        channels
            .iter()
            .enumerate()
            .map(
                |(index, &level)| match channel_side(index, channels.len()) {
                    Some(ChannelSide::Left) => scale(level, left, new_left),
                    Some(ChannelSide::Right) => scale(level, right, new_right),
                    None => level,
                },
            )
            .collect(),
    )
}

/// An active endpoint as Core Audio describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceRecord {
    /// The endpoint id string (stable across restarts).
    pub id: String,
    /// The friendly name; `None` when the property is missing.
    pub name: Option<String>,
    pub form_factor: Option<u32>,
    pub is_default: bool,
    /// The master volume scalar, read for the default endpoint only.
    pub volume: Option<f32>,
    /// The mute, read for the default endpoint only.
    pub muted: Option<bool>,
}

impl DeviceRecord {
    fn device(&self) -> OutputDevice {
        OutputDevice {
            uid: self.id.clone(),
            name: self.name.clone().unwrap_or_else(|| self.id.clone()),
            transport: transport(self.form_factor),
        }
    }
}

/// The snapshot of the render endpoints `outputs`, the capture endpoints `inputs` and the
/// `processes`; the first endpoint marked default is the default of its side.
pub fn snapshot(
    outputs: &[DeviceRecord],
    inputs: &[DeviceRecord],
    processes: Vec<AudioProcess>,
) -> AudioSnapshot {
    let output = outputs.iter().find(|device| device.is_default);
    let input = inputs.iter().find(|device| device.is_default);
    AudioSnapshot {
        processes,
        default_output: output.map(|device| device.id.clone()),
        output_muted: output.and_then(|device| device.muted),
        input_muted: input.and_then(|device| device.muted),
        output_volume: output.and_then(|device| device.volume.map(crate::clamp_volume)),
        outputs: outputs.iter().map(DeviceRecord::device).collect(),
        default_input: input.map(|device| device.id.clone()),
        input_volume: input.and_then(|device| device.volume.map(crate::clamp_volume)),
        inputs: inputs.iter().map(DeviceRecord::device).collect(),
    }
}

/// An audio session of a render endpoint: its process and `AudioSessionState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionRecord {
    pub pid: u32,
    pub state: i32,
}

/// Each process that holds a session once, by pid: playing while any of its sessions is
/// active. Pid 0 (the system sounds) and expired sessions are left out; `name_of` gives a
/// process's short name.
pub fn processes(
    sessions: &[SessionRecord],
    mut name_of: impl FnMut(u32) -> Option<String>,
) -> Vec<AudioProcess> {
    let mut playing: BTreeMap<u32, bool> = BTreeMap::new();
    for session in sessions {
        if session.pid == 0 || session.state == SESSION_EXPIRED {
            continue;
        }
        *playing.entry(session.pid).or_default() |= session.state == SESSION_ACTIVE;
    }
    playing
        .into_iter()
        .map(|(pid, is_playing)| AudioProcess {
            pid: Pid(pid),
            app_id: None,
            name: name_of(pid),
            is_playing,
            app: None,
        })
        .collect()
}

/// When a burst of change notifications that began at `first` and last had one at `last` is
/// pushed: a quiet `MERGE_WINDOW` after the last, at most `MAX_MERGE` after the first.
pub fn burst_deadline(first: Instant, last: Instant) -> Instant {
    (last + MERGE_WINDOW).min(first + MAX_MERGE)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    fn all_close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| close(*a, *b))
    }

    #[test]
    fn form_factors_pick_their_icon_and_anything_else_is_other() {
        assert_eq!(transport(Some(SPEAKERS)), Transport::BuiltInSpeakers);
        assert_eq!(transport(Some(HEADPHONES)), Transport::Headphones);
        assert_eq!(transport(Some(HEADSET)), Transport::Headphones);
        assert_eq!(transport(Some(HANDSET)), Transport::Headphones);
        assert_eq!(
            transport(Some(DIGITAL_AUDIO_DISPLAY_DEVICE)),
            Transport::Display
        );
        // Remote network device, line level, microphone, digital passthrough, S/PDIF, unknown.
        for other in [0, 2, 4, 7, 8, 10, 11, u32::MAX] {
            assert_eq!(transport(Some(other)), Transport::Other, "{other}");
        }
        assert_eq!(transport(None), Transport::Other);
    }

    #[test]
    fn channels_take_their_side_in_the_usual_speaker_order() {
        use ChannelSide::{Left, Right};
        let sides = |count: usize| {
            (0..count)
                .map(|i| channel_side(i, count))
                .collect::<Vec<_>>()
        };
        assert_eq!(sides(0), vec![]);
        assert_eq!(sides(1), vec![None]);
        assert_eq!(sides(2), vec![Some(Left), Some(Right)]);
        assert_eq!(sides(3), vec![Some(Left), Some(Right), None]);
        assert_eq!(
            sides(4),
            vec![Some(Left), Some(Right), Some(Left), Some(Right)]
        );
        assert_eq!(
            sides(6),
            vec![Some(Left), Some(Right), None, None, Some(Left), Some(Right)]
        );
        assert_eq!(
            sides(8),
            vec![
                Some(Left),
                Some(Right),
                None,
                None,
                Some(Left),
                Some(Right),
                Some(Left),
                Some(Right)
            ]
        );
        assert_eq!(channel_side(2, 2), None, "past the last channel");
    }

    #[test]
    fn a_mono_or_empty_endpoint_has_no_balance() {
        assert_eq!(balance(&[]), None);
        assert_eq!(balance(&[0.7]), None);
        assert_eq!(with_balance(&[], 0.5), None);
        assert_eq!(with_balance(&[0.7], 0.0), None);
    }

    #[test]
    fn the_stereo_balance_is_read_from_the_two_channels() {
        assert_eq!(balance(&[0.5, 0.5]), Some(0.5));
        assert_eq!(balance(&[0.0, 0.0]), Some(0.5), "silence is the centre");
        assert_eq!(balance(&[1.0, 1.0]), Some(0.5));
        assert_eq!(balance(&[0.8, 0.0]), Some(0.0));
        assert_eq!(balance(&[0.0, 0.8]), Some(1.0));
        assert!(close(balance(&[1.0, 0.5]).unwrap(), 0.25));
        assert!(close(balance(&[0.5, 1.0]).unwrap(), 0.75));
    }

    #[test]
    fn setting_the_stereo_balance_keeps_the_louder_channel_at_the_master_level() {
        assert_eq!(with_balance(&[0.6, 0.6], 0.5), Some(vec![0.6, 0.6]));
        assert_eq!(with_balance(&[0.6, 0.6], 0.0), Some(vec![0.6, 0.0]));
        assert_eq!(with_balance(&[0.6, 0.6], 1.0), Some(vec![0.0, 0.6]));
        assert!(all_close(
            &with_balance(&[0.6, 0.3], 0.75).unwrap(),
            &[0.3, 0.6]
        ));
        assert!(all_close(
            &with_balance(&[0.6, 0.6], 0.25).unwrap(),
            &[0.6, 0.3]
        ));
        for wanted in [0.0f32, 0.1, 0.33, 0.5, 0.71, 1.0] {
            let set = with_balance(&[0.9, 0.4], wanted).unwrap();
            assert!(close(balance(&set).unwrap(), wanted), "{wanted}: {set:?}");
            assert!(close(set[0].max(set[1]), 0.9), "{wanted}: {set:?}");
        }
    }

    #[test]
    fn a_master_of_zero_stays_silent_and_one_stays_full() {
        assert_eq!(with_balance(&[0.0, 0.0], 0.0), Some(vec![0.0, 0.0]));
        assert_eq!(with_balance(&[0.0, 0.0], 0.8), Some(vec![0.0, 0.0]));
        assert_eq!(with_balance(&[1.0, 1.0], 0.0), Some(vec![1.0, 0.0]));
        assert_eq!(with_balance(&[1.0, 1.0], 1.0), Some(vec![0.0, 1.0]));
        assert_eq!(with_balance(&[1.0, 1.0], 0.5), Some(vec![1.0, 1.0]));
        let set = with_balance(&[1.0, 0.0], 0.75).unwrap();
        assert!(all_close(&set, &[0.5, 1.0]), "{set:?}");
    }

    #[test]
    fn out_of_range_balances_are_clamped_and_results_stay_scalars() {
        assert_eq!(
            with_balance(&[0.5, 0.5], -2.0),
            with_balance(&[0.5, 0.5], 0.0)
        );
        assert_eq!(
            with_balance(&[0.5, 0.5], 3.0),
            with_balance(&[0.5, 0.5], 1.0)
        );
        for level in with_balance(&[1.0, 0.2, 1.0, 0.0, 0.9, 0.1], 0.3).unwrap() {
            assert!((0.0..=1.0).contains(&level), "{level}");
        }
    }

    #[test]
    fn six_channels_balance_the_side_pairs_and_keep_the_centre_and_lfe() {
        let surround = [0.8, 0.8, 0.5, 0.3, 0.6, 0.6];
        assert!(close(balance(&surround).unwrap(), 0.5));
        let left = with_balance(&surround, 0.0).unwrap();
        assert!(
            all_close(&left, &[0.8, 0.0, 0.5, 0.3, 0.6, 0.0]),
            "{left:?}"
        );
        let right = with_balance(&surround, 0.75).unwrap();
        assert!(
            all_close(&right, &[0.4, 0.8, 0.5, 0.3, 0.3, 0.6]),
            "{right:?}"
        );
        assert!(close(balance(&right).unwrap(), 0.75));
        // A side made silent comes back at the louder side's mean level.
        let back = with_balance(&left, 0.5).unwrap();
        assert!(
            all_close(&back, &[0.8, 0.7, 0.5, 0.3, 0.6, 0.7]),
            "{back:?}"
        );
    }

    fn device(id: &str, is_default: bool) -> DeviceRecord {
        DeviceRecord {
            id: id.into(),
            name: Some(format!("{id} name")),
            form_factor: Some(SPEAKERS),
            is_default,
            volume: is_default.then_some(0.4),
            muted: is_default.then_some(false),
        }
    }

    #[test]
    fn no_devices_give_an_empty_snapshot() {
        assert_eq!(snapshot(&[], &[], Vec::new()), AudioSnapshot::default());
    }

    #[test]
    fn one_default_device_on_each_side_fills_both_sides() {
        let mut mic = device("mic", true);
        mic.form_factor = Some(4);
        mic.muted = Some(true);
        mic.volume = Some(1.5);
        let snapshot = snapshot(&[device("out", true)], &[mic], Vec::new());
        assert_eq!(snapshot.default_output.as_deref(), Some("out"));
        assert_eq!(snapshot.output_volume, Some(0.4));
        assert_eq!(snapshot.output_muted, Some(false));
        assert_eq!(
            snapshot.outputs,
            vec![OutputDevice {
                uid: "out".into(),
                name: "out name".into(),
                transport: Transport::BuiltInSpeakers,
            }]
        );
        assert_eq!(snapshot.default_input.as_deref(), Some("mic"));
        assert_eq!(snapshot.input_volume, Some(1.0), "clamped to a scalar");
        assert_eq!(snapshot.input_muted, Some(true));
        assert_eq!(snapshot.inputs[0].transport, Transport::Other);
    }

    #[test]
    fn devices_without_a_default_are_listed_but_none_is_the_default() {
        let snapshot = snapshot(&[device("a", false), device("b", false)], &[], Vec::new());
        assert_eq!(snapshot.outputs.len(), 2);
        assert_eq!(snapshot.default_output, None);
        assert_eq!(snapshot.output_volume, None);
        assert_eq!(snapshot.output_muted, None);
        assert_eq!(snapshot.default_input, None);
        assert!(snapshot.inputs.is_empty());
    }

    #[test]
    fn the_first_default_wins_and_a_missing_name_shows_the_id() {
        let mut nameless = device("b", true);
        nameless.name = None;
        nameless.form_factor = None;
        nameless.volume = None;
        let snapshot = snapshot(
            &[device("a", false), nameless, device("c", true)],
            &[],
            Vec::new(),
        );
        assert_eq!(snapshot.default_output.as_deref(), Some("b"));
        assert_eq!(snapshot.output_volume, None, "no volume control");
        assert_eq!(snapshot.outputs[1].name, "b");
        assert_eq!(snapshot.outputs[1].transport, Transport::Other);
        let order: Vec<&str> = snapshot.outputs.iter().map(|d| d.uid.as_str()).collect();
        assert_eq!(order, ["a", "b", "c"]);
    }

    fn session(pid: u32, state: i32) -> SessionRecord {
        SessionRecord { pid, state }
    }

    #[test]
    fn sessions_give_each_process_once_and_skip_the_system_sounds() {
        let sessions = [
            session(30, 0),
            session(0, SESSION_ACTIVE),
            session(10, 0),
            session(30, SESSION_ACTIVE),
            session(10, 0),
            session(20, SESSION_EXPIRED),
            session(40, SESSION_EXPIRED),
            session(40, SESSION_ACTIVE),
        ];
        let mut asked = Vec::new();
        let listed = processes(&sessions, |pid| {
            asked.push(pid);
            (pid != 10).then(|| format!("p{pid}.exe"))
        });
        let summary: Vec<(u32, bool, Option<&str>)> = listed
            .iter()
            .map(|p| (p.pid.0, p.is_playing, p.name.as_deref()))
            .collect();
        assert_eq!(
            summary,
            [
                (10, false, None),
                (30, true, Some("p30.exe")),
                (40, true, Some("p40.exe"))
            ]
        );
        assert_eq!(asked, [10, 30, 40], "each name is asked once");
        assert!(listed.iter().all(|p| p.app_id.is_none() && p.app.is_none()));
    }

    #[test]
    fn no_sessions_or_only_system_sounds_give_no_process() {
        assert!(processes(&[], |_| None).is_empty());
        assert!(processes(&[session(0, SESSION_ACTIVE), session(0, 0)], |_| None).is_empty());
    }

    #[test]
    fn a_burst_waits_for_quiet_but_never_past_its_cap() {
        let start = Instant::now();
        assert_eq!(burst_deadline(start, start), start + MERGE_WINDOW);
        let later = start + Duration::from_millis(300);
        assert_eq!(burst_deadline(start, later), later + MERGE_WINDOW);
        let late = start + MAX_MERGE;
        assert_eq!(burst_deadline(start, late), start + MAX_MERGE);
        let edge = start + MAX_MERGE - MERGE_WINDOW;
        assert_eq!(burst_deadline(start, edge), start + MAX_MERGE);
    }
}
