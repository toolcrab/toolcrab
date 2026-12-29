//! The plain parts of Windows sound: the icon of an endpoint's form factor, the balance of an
//! endpoint's channel volumes, the snapshot built from device and session records, and when a burst
//! of change notifications is pushed, whether choosing the default device works ([`PolicyCheck`],
//! [`choice_verdict`]) and whether sending an app to another device works ([`AppPolicyCheck`],
//! [`route_outcome`]), and which failures point at those interfaces ([`interface_fault`]). Plain
//! Rust, so it builds and is tested on every OS.

use std::collections::BTreeMap;
use std::time::Instant;

use crate::audio::{ControlState, DefaultDevice, TapError};
use crate::{AudioProcess, AudioSnapshot, MAX_MERGE, MERGE_WINDOW, OutputDevice, Pid, Transport};

/// `EndpointFormFactor` numbers (`PKEY_AudioEndpoint_FormFactor`).
pub const SPEAKERS: u32 = 1;
pub const HEADPHONES: u32 = 3;
pub const HEADSET: u32 = 5;
pub const HANDSET: u32 = 6;
pub const DIGITAL_AUDIO_DISPLAY_DEVICE: u32 = 9;

/// `AudioSessionState` numbers.
pub const SESSION_INACTIVE: i32 = 0;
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
    /// The master volume scalar, read for the default endpoint only (else absent).
    pub volume: ControlState<f32>,
    /// The mute, read for the default endpoint only (else absent).
    pub muted: ControlState<bool>,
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

/// A default device that is not in the list, so its controls were not read.
const NOT_LISTED: TapError = TapError::Failed {
    step: "read the controls of the default device",
    status: 0,
};

/// The state of a control of the default device of one side, `read` from its record. Without a
/// record it is absent only when there is no default device; a failed lookup of the device keeps
/// its error.
fn control_of<T: Clone>(
    default: &DefaultDevice,
    read: Option<&ControlState<T>>,
) -> ControlState<T> {
    match (read, default) {
        (Some(state), _) => state.clone(),
        (None, DefaultDevice::Missing) => ControlState::Absent,
        (None, DefaultDevice::Failed(error)) => ControlState::Failed(error.clone()),
        (None, DefaultDevice::Present(_)) => ControlState::Failed(NOT_LISTED),
    }
}

/// The snapshot of the render endpoints `outputs`, the capture endpoints `inputs` and the
/// `processes`, each side with what the lookup of its default device gave; the volume and the mute
/// of a side are those of the first endpoint marked default.
pub fn snapshot(
    (outputs, default_output): (&[DeviceRecord], DefaultDevice),
    (inputs, default_input): (&[DeviceRecord], DefaultDevice),
    processes: Vec<AudioProcess>,
) -> AudioSnapshot {
    let output = outputs.iter().find(|device| device.is_default);
    let input = inputs.iter().find(|device| device.is_default);
    let muted = |default: &DefaultDevice, device: Option<&DeviceRecord>| {
        control_of(default, device.map(|device| &device.muted))
    };
    let volume = |default: &DefaultDevice, device: Option<&DeviceRecord>| {
        let state = control_of(default, device.map(|device| &device.volume));
        match state {
            ControlState::Present(volume) => ControlState::Present(crate::clamp_volume(volume)),
            state => state,
        }
    };
    AudioSnapshot {
        processes,
        output_muted: muted(&default_output, output),
        input_muted: muted(&default_input, input),
        output_volume: volume(&default_output, output),
        input_volume: volume(&default_input, input),
        default_output,
        outputs: outputs.iter().map(DeviceRecord::device).collect(),
        default_input,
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

/// When a burst of change notifications that began at `first` and last had one at `last` is pushed:
/// a quiet [`MERGE_WINDOW`] after the last, at most [`MAX_MERGE`] after the first.
pub fn burst_deadline(first: Instant, last: Instant) -> Instant {
    (last + MERGE_WINDOW).min(first + MAX_MERGE)
}

/// What the check of the undocumented `IPolicyConfig` (choosing the default device) found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyCheck {
    Works,
    /// The policy class cannot be created.
    NoClass,
    /// The class does not answer for the interface id.
    NoInterface,
    /// The object's method table is missing or points outside the module that implements it.
    BadTable,
    /// The check itself could not run (its thread or COM did not start).
    NotChecked,
}

impl PolicyCheck {
    /// Its words in `toolcrab doctor`.
    pub fn word(self) -> &'static str {
        match self {
            PolicyCheck::Works => "available (IPolicyConfig)",
            PolicyCheck::NoClass => "absent (IPolicyConfig: no class)",
            PolicyCheck::NoInterface => "absent (IPolicyConfig: no interface)",
            PolicyCheck::BadTable => "absent (IPolicyConfig: unexpected method table)",
            PolicyCheck::NotChecked => "absent (IPolicyConfig: the check could not run)",
        }
    }
}

/// Whether HRESULT `result` points at the undocumented interface itself rather than at the one
/// device or process it was asked about: the method is not there (`E_NOTIMPL`,
/// `E_NOINTERFACE`, `E_POINTER`) or the audio service could not be reached (an RPC failure).
/// `E_INVALIDARG` (a process unknown to the audio service, a device id it refuses) and
/// `E_ACCESSDENIED` are about the one call.
pub fn interface_fault(result: i32) -> bool {
    const E_NOTIMPL: u32 = 0x8000_4001;
    const E_NOINTERFACE: u32 = 0x8000_4002;
    const E_POINTER: u32 = 0x8000_4003;
    const FACILITY_RPC: u32 = 1;
    const FACILITY_WIN32: u32 = 7;
    let code = result as u32;
    let facility = (code >> 16) & 0x1fff;
    let failed = result < 0;
    matches!(code, E_NOTIMPL | E_NOINTERFACE | E_POINTER)
        || (failed && facility == FACILITY_RPC)
        // The Win32 RPC_S_* errors.
        || (failed && facility == FACILITY_WIN32 && (1700..2000).contains(&(code & 0xffff)))
}

/// What came of one choice of the default device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceVerdict {
    /// Every role reads back the device asked for.
    Worked,
    /// Every call succeeded and the default has not followed yet: read it again.
    Wait,
    /// This switch failed (the device refused it or went away); the pickers stay.
    Failed,
    /// The interface does not do what it should: the pickers are withdrawn for the run.
    Broken,
}

/// The verdict on one choice of the default device: each role's call answered `results` (HRESULTs),
/// the default reads back `now_default` per role; `waited_out` once the read-back had a clearly
/// sufficient time, and whether the device `asked` for is `still_active` then. Only interface-level
/// evidence breaks it: an [`interface_fault`], or every call succeeded and the default never
/// followed while the device stayed active.
pub fn choice_verdict(
    results: &[i32],
    asked: &str,
    now_default: &[Option<String>],
    waited_out: bool,
    still_active: bool,
) -> ChoiceVerdict {
    if results.iter().any(|result| interface_fault(*result)) {
        return ChoiceVerdict::Broken;
    }
    if results.is_empty() || results.iter().any(|result| *result < 0) {
        return ChoiceVerdict::Failed;
    }
    let followed = !now_default.is_empty()
        && now_default.iter().all(|id| {
            id.as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(asked))
        });
    match (followed, waited_out, still_active) {
        (true, _, _) => ChoiceVerdict::Worked,
        (false, false, _) => ChoiceVerdict::Wait,
        (false, true, true) => ChoiceVerdict::Broken,
        (false, true, false) => ChoiceVerdict::Failed,
    }
}

/// What the check of the undocumented `IAudioPolicyConfig` (an app's own output device) found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppPolicyCheck {
    /// It answers for the interface id of Windows 10 21H2 and later.
    Works,
    /// It answers for the interface id of the builds before 21H2.
    WorksBefore21H2,
    /// The activation factory cannot be had.
    NoClass,
    /// The factory answers for neither interface id.
    NoInterface,
    /// The object's method table is missing or points outside the module that implements it.
    BadTable,
    /// The check itself could not run (its thread or COM did not start).
    NotChecked,
}

impl AppPolicyCheck {
    pub fn works(self) -> bool {
        matches!(
            self,
            AppPolicyCheck::Works | AppPolicyCheck::WorksBefore21H2
        )
    }

    /// Its words in `toolcrab doctor`.
    pub fn word(self) -> &'static str {
        match self {
            AppPolicyCheck::Works => "available (IAudioPolicyConfig 21H2)",
            AppPolicyCheck::WorksBefore21H2 => "available (IAudioPolicyConfig before 21H2)",
            AppPolicyCheck::NoClass => "absent (IAudioPolicyConfig: no class)",
            AppPolicyCheck::NoInterface => "absent (IAudioPolicyConfig: no interface)",
            AppPolicyCheck::BadTable => "absent (IAudioPolicyConfig: unexpected method table)",
            AppPolicyCheck::NotChecked => "absent (IAudioPolicyConfig: the check could not run)",
        }
    }
}

/// The device interface class of render endpoints.
const RENDER_INTERFACE: &str = "{e6327cad-dcec-4949-ae8a-991e976a79d2}";

/// The path of render endpoint `id` (`IMMDevice::GetId`) as `IAudioPolicyConfig` takes it and
/// reads it back; it refuses the bare id.
pub fn render_endpoint_path(id: &str) -> String {
    format!(r"\\?\SWD#MMDEVAPI#{id}#{RENDER_INTERFACE}")
}

/// Whether an app's own device as read back (`read`, per role) is already device path `asked`.
pub fn routed_to(read: &[String], asked: &str) -> bool {
    !read.is_empty() && read.iter().all(|read| read.eq_ignore_ascii_case(asked))
}

/// One process's answer when it is sent to another device: the result of each role's call
/// (HRESULTs; none when it was not called), the device read back per role afterwards or the
/// HRESULT of the read that failed, and whether the process had ended by then.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteAnswer {
    pub set: Vec<i32>,
    pub read: Result<Vec<String>, i32>,
    pub gone: bool,
}

/// How sending one app (the processes of one exe) to another device went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteOutcome {
    /// A live process reads the device back.
    Worked,
    /// Every process ended before it could be sent: nothing says the interface is broken.
    Gone,
    /// No live process took it, each for a reason of its own (one the audio service does not
    /// know or refuses): this app stays where it plays, the others can still be sent.
    Refused,
    /// The interface itself failed ([`interface_fault`]), or a call succeeded and the device did
    /// not read back as asked: the per-app device buttons are withdrawn for the rest of the run.
    Broken,
}

/// How the `answers` of an app's processes add up when it is sent to device path `asked`.
pub fn route_outcome(answers: &[RouteAnswer], asked: &str) -> RouteOutcome {
    let live: Vec<&RouteAnswer> = answers.iter().filter(|answer| !answer.gone).collect();
    if live.is_empty() {
        return RouteOutcome::Gone;
    }
    let faults = |answer: &&RouteAnswer| {
        answer.set.iter().any(|result| interface_fault(*result))
            || answer
                .read
                .as_ref()
                .is_err_and(|result| interface_fault(*result))
    };
    let set_ok = |answer: &&RouteAnswer| answer.set.iter().all(|result| *result >= 0);
    let reads_back = |answer: &&RouteAnswer| {
        answer
            .read
            .as_ref()
            .is_ok_and(|read| routed_to(read, asked))
    };
    let ignored = |answer: &&RouteAnswer| {
        !answer.set.is_empty() && set_ok(answer) && answer.read.is_ok() && !reads_back(answer)
    };
    if live.iter().any(|answer| faults(answer) || ignored(answer)) {
        RouteOutcome::Broken
    } else if live
        .iter()
        .any(|answer| set_ok(answer) && reads_back(answer))
    {
        RouteOutcome::Worked
    } else {
        RouteOutcome::Refused
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const INVALID_ARG: i32 = 0x8007_0057_u32 as i32;
    const ACCESS_DENIED: i32 = 0x8007_0005_u32 as i32;
    const NO_INTERFACE: i32 = 0x8000_4002_u32 as i32;
    const RPC_UNAVAILABLE: i32 = 0x8007_06ba_u32 as i32;
    const RPC_DISCONNECTED: i32 = 0x8001_0108_u32 as i32;

    #[test]
    fn only_a_missing_method_or_an_unreachable_service_is_the_interface_s_fault() {
        for fault in [
            0x8000_4001_u32 as i32,
            NO_INTERFACE,
            0x8000_4003_u32 as i32,
            RPC_UNAVAILABLE,
            0x8007_06be_u32 as i32,
            RPC_DISCONNECTED,
        ] {
            assert!(interface_fault(fault), "{fault:#x}");
        }
        for one_call in [
            0,
            1,
            INVALID_ARG,
            ACCESS_DENIED,
            0x8000_4005_u32 as i32,
            0x8889_0004_u32 as i32,
            0x8007_0490_u32 as i32,
            0x0001_0108,
        ] {
            assert!(!interface_fault(one_call), "{one_call:#x}");
        }
    }

    #[test]
    fn a_choice_works_once_every_role_reads_back_the_device() {
        let asked = "{0.0.0.00000000}.{abc}";
        let now = |id: &str| vec![Some(id.to_string()); 3];
        let verdict = |results: &[i32], read: &[Option<String>]| {
            choice_verdict(results, asked, read, false, true)
        };
        assert_eq!(verdict(&[0, 0, 0], &now(asked)), ChoiceVerdict::Worked);
        assert_eq!(
            verdict(&[1, 0, 0], &now(&asked.to_uppercase())),
            ChoiceVerdict::Worked,
            "S_FALSE succeeds, the id's case does not matter"
        );
        let other = now("{0.0.0.00000000}.{other}");
        assert_eq!(verdict(&[0, 0, 0], &other), ChoiceVerdict::Wait);
        let one_role_stayed = vec![Some(asked.to_string()), None, Some(asked.to_string())];
        assert_eq!(verdict(&[0, 0, 0], &one_role_stayed), ChoiceVerdict::Wait);
        assert_eq!(
            verdict(&[0, 0, 0], &[]),
            ChoiceVerdict::Wait,
            "nothing read back"
        );
    }

    #[test]
    fn a_failed_switch_hides_the_pickers_only_on_evidence_against_the_interface() {
        let asked = "{0.0.0.00000000}.{abc}";
        let stayed = vec![Some("{0.0.0.00000000}.{other}".to_string()); 3];
        let verdict = |results: &[i32], waited_out: bool, still_active: bool| {
            choice_verdict(results, asked, &stayed, waited_out, still_active)
        };
        for one_device in [INVALID_ARG, ACCESS_DENIED, 0x8889_0004_u32 as i32] {
            assert_eq!(
                verdict(&[0, one_device, 0], false, true),
                ChoiceVerdict::Failed,
                "{one_device:#x}: this device, not the interface"
            );
        }
        for fault in [NO_INTERFACE, RPC_UNAVAILABLE, RPC_DISCONNECTED] {
            assert_eq!(
                verdict(&[0, fault, INVALID_ARG], false, true),
                ChoiceVerdict::Broken,
                "{fault:#x}"
            );
        }
        assert_eq!(
            verdict(&[0, 0, 0], true, true),
            ChoiceVerdict::Broken,
            "every call said yes and the default never followed"
        );
        assert_eq!(
            verdict(&[0, 0, 0], true, false),
            ChoiceVerdict::Failed,
            "the device went away meanwhile"
        );
        assert_eq!(
            verdict(&[], true, true),
            ChoiceVerdict::Failed,
            "nothing called"
        );
    }

    #[test]
    fn the_policy_check_says_why_it_is_absent() {
        assert!(PolicyCheck::Works.word().starts_with("available"));
        for absent in [
            PolicyCheck::NoClass,
            PolicyCheck::NoInterface,
            PolicyCheck::BadTable,
            PolicyCheck::NotChecked,
        ] {
            assert!(absent.word().starts_with("absent ("), "{absent:?}");
        }
        assert!(
            !PolicyCheck::NotChecked.word().contains("no class"),
            "a check that did not run says so"
        );
    }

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
            volume: is_default.then_some(0.4).into(),
            muted: is_default.then_some(false).into(),
        }
    }

    fn failed(status: i32) -> TapError {
        TapError::Failed {
            step: "ask the device",
            status,
        }
    }

    fn present(id: &str) -> DefaultDevice {
        DefaultDevice::Present(id.into())
    }

    #[test]
    fn no_devices_give_an_empty_snapshot() {
        let none = || (&[][..], DefaultDevice::Missing);
        assert_eq!(
            snapshot(none(), none(), Vec::new()),
            AudioSnapshot::default()
        );
    }

    #[test]
    fn a_failed_lookup_of_a_default_device_keeps_the_rest_of_the_snapshot() {
        let snapshot = snapshot(
            (&[device("a", false)], DefaultDevice::Failed(failed(-1))),
            (&[device("mic", true)], present("mic")),
            Vec::new(),
        );
        assert_eq!(snapshot.default_output, DefaultDevice::Failed(failed(-1)));
        assert_eq!(snapshot.output_volume, ControlState::Failed(failed(-1)));
        assert_eq!(snapshot.output_muted, ControlState::Failed(failed(-1)));
        assert_eq!(snapshot.outputs.len(), 1);
        assert_eq!(snapshot.default_input, present("mic"));
        assert_eq!(snapshot.input_volume, ControlState::Present(0.4));
    }

    #[test]
    fn a_failed_lookup_of_a_control_keeps_its_error_and_the_other_controls() {
        let mut out = device("out", true);
        out.muted = ControlState::Failed(failed(5));
        let mut mic = device("mic", true);
        mic.volume = ControlState::Failed(failed(6));
        mic.muted = ControlState::Absent;
        let snapshot = snapshot(
            (&[out], present("out")),
            (&[mic], present("mic")),
            Vec::new(),
        );
        assert_eq!(snapshot.default_output, present("out"));
        assert_eq!(snapshot.output_muted, ControlState::Failed(failed(5)));
        assert_eq!(snapshot.output_volume, ControlState::Present(0.4));
        assert_eq!(snapshot.input_volume, ControlState::Failed(failed(6)));
        assert_eq!(snapshot.input_muted, ControlState::Absent);
    }

    #[test]
    fn the_controls_of_a_default_device_that_is_not_listed_are_not_known() {
        let snapshot = snapshot(
            (&[device("a", false)], present("gone")),
            (&[], present("mic")),
            Vec::new(),
        );
        for muted in [snapshot.output_muted, snapshot.input_muted] {
            assert_eq!(muted, ControlState::Failed(NOT_LISTED));
        }
        for level in [snapshot.output_volume, snapshot.input_volume] {
            assert_eq!(level, ControlState::Failed(NOT_LISTED));
        }
    }

    #[test]
    fn one_default_device_on_each_side_fills_both_sides() {
        let mut mic = device("mic", true);
        mic.form_factor = Some(4);
        mic.muted = ControlState::Present(true);
        mic.volume = ControlState::Present(1.5);
        let snapshot = snapshot(
            (&[device("out", true)], present("out")),
            (&[mic], present("mic")),
            Vec::new(),
        );
        assert_eq!(snapshot.default_output, present("out"));
        assert_eq!(snapshot.output_volume, ControlState::Present(0.4));
        assert_eq!(snapshot.output_muted, ControlState::Present(false));
        assert_eq!(
            snapshot.outputs,
            vec![OutputDevice {
                uid: "out".into(),
                name: "out name".into(),
                transport: Transport::BuiltInSpeakers,
            }]
        );
        assert_eq!(snapshot.default_input, present("mic"));
        assert_eq!(snapshot.input_volume, ControlState::Present(1.0), "clamped");
        assert_eq!(snapshot.input_muted, ControlState::Present(true));
        assert_eq!(snapshot.inputs[0].transport, Transport::Other);
    }

    #[test]
    fn devices_without_a_default_are_listed_but_none_is_the_default() {
        let snapshot = snapshot(
            (
                &[device("a", false), device("b", false)],
                DefaultDevice::Missing,
            ),
            (&[], DefaultDevice::Missing),
            Vec::new(),
        );
        assert_eq!(snapshot.outputs.len(), 2);
        assert_eq!(snapshot.default_output, DefaultDevice::Missing);
        assert_eq!(snapshot.output_volume, ControlState::Absent);
        assert_eq!(snapshot.output_muted, ControlState::Absent);
        assert_eq!(snapshot.default_input, DefaultDevice::Missing);
        assert!(snapshot.inputs.is_empty());
    }

    #[test]
    fn the_first_default_wins_and_a_missing_name_shows_the_id() {
        let mut nameless = device("b", true);
        nameless.name = None;
        nameless.form_factor = None;
        nameless.volume = ControlState::Absent;
        let snapshot = snapshot(
            (
                &[device("a", false), nameless, device("c", true)],
                present("b"),
            ),
            (&[], DefaultDevice::Missing),
            Vec::new(),
        );
        assert_eq!(snapshot.default_output, present("b"));
        assert_eq!(snapshot.output_volume, ControlState::Absent);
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

    #[test]
    fn an_app_goes_to_the_device_path_the_policy_takes() {
        assert_eq!(
            render_endpoint_path("{0.0.0.00000000}.{71089e08-c16a-4287-99fd-d39022a4429d}"),
            r"\\?\SWD#MMDEVAPI#{0.0.0.00000000}.{71089e08-c16a-4287-99fd-d39022a4429d}#{e6327cad-dcec-4949-ae8a-991e976a79d2}"
        );
    }

    #[test]
    fn an_app_reads_as_routed_only_when_every_role_has_the_device() {
        let asked = r"\\?\SWD#MMDEVAPI#{b}#{e6327cad}";
        let read = |roles: &[&str]| roles.iter().map(|r| r.to_string()).collect::<Vec<_>>();
        assert!(routed_to(&read(&[asked, &asked.to_uppercase()]), asked));
        assert!(!routed_to(&read(&[asked, ""]), asked));
        assert!(!routed_to(&read(&["", ""]), asked));
        assert!(!routed_to(&[], asked));
    }

    fn answer(set: &[i32], read: Result<&[&str], i32>, gone: bool) -> RouteAnswer {
        RouteAnswer {
            set: set.to_vec(),
            read: read.map(|read| read.iter().map(|read| read.to_string()).collect()),
            gone,
        }
    }

    const ASKED: &str =
        r"\\?\SWD#MMDEVAPI#{0.0.0.00000000}.{b}#{e6327cad-dcec-4949-ae8a-991e976a79d2}";

    #[test]
    fn an_app_is_routed_when_a_live_process_took_it_and_reads_it_back() {
        let took = answer(&[0, 0], Ok(&[ASKED, ASKED]), false);
        assert_eq!(
            route_outcome(std::slice::from_ref(&took), ASKED),
            RouteOutcome::Worked
        );
        let upper = ASKED.to_uppercase();
        assert_eq!(
            route_outcome(&[answer(&[0, 0], Ok(&[&upper, ASKED]), false)], ASKED),
            RouteOutcome::Worked,
            "the case of the id does not matter"
        );
        assert_eq!(
            route_outcome(&[answer(&[], Ok(&[ASKED, ASKED]), false)], ASKED),
            RouteOutcome::Worked,
            "already there, so not set again"
        );
        let helper = answer(&[INVALID_ARG, INVALID_ARG], Err(INVALID_ARG), false);
        assert_eq!(
            route_outcome(&[took.clone(), helper], ASKED),
            RouteOutcome::Worked,
            "a helper process without sound, which the audio service does not know"
        );
        let ended = answer(&[INVALID_ARG, INVALID_ARG], Err(INVALID_ARG), true);
        assert_eq!(
            route_outcome(&[took, ended.clone()], ASKED),
            RouteOutcome::Worked
        );
        assert_eq!(route_outcome(&[ended], ASKED), RouteOutcome::Gone);
        assert_eq!(route_outcome(&[], ASKED), RouteOutcome::Gone);
    }

    #[test]
    fn an_app_the_audio_service_refuses_stays_unrouted_and_nothing_is_withdrawn() {
        for refused in [
            answer(&[INVALID_ARG, INVALID_ARG], Err(INVALID_ARG), false),
            answer(&[ACCESS_DENIED, ACCESS_DENIED], Ok(&["", ""]), false),
            answer(&[], Err(INVALID_ARG), false),
            answer(&[0, 0], Err(ACCESS_DENIED), false),
        ] {
            assert_eq!(
                route_outcome(std::slice::from_ref(&refused), ASKED),
                RouteOutcome::Refused,
                "{refused:?}"
            );
        }
    }

    #[test]
    fn an_interface_fault_or_an_ignored_route_breaks_it_for_every_app() {
        let took = answer(&[0, 0], Ok(&[ASKED, ASKED]), false);
        for broken in [
            answer(&[0, 0], Ok(&["", ""]), false),
            answer(&[0, 0], Ok(&[ASKED, ""]), false),
            answer(&[NO_INTERFACE, NO_INTERFACE], Err(NO_INTERFACE), false),
            answer(&[0, RPC_DISCONNECTED], Ok(&[ASKED, ASKED]), false),
            answer(&[0, 0], Err(RPC_UNAVAILABLE), false),
            answer(&[], Err(RPC_UNAVAILABLE), false),
        ] {
            assert_eq!(
                route_outcome(&[took.clone(), broken.clone()], ASKED),
                RouteOutcome::Broken,
                "{broken:?}"
            );
        }
    }

    #[test]
    fn the_app_policy_check_says_which_interface_id_answered() {
        assert!(AppPolicyCheck::Works.works());
        assert!(AppPolicyCheck::WorksBefore21H2.works());
        for broken in [
            AppPolicyCheck::NoClass,
            AppPolicyCheck::NoInterface,
            AppPolicyCheck::BadTable,
            AppPolicyCheck::NotChecked,
        ] {
            assert!(!broken.works());
            assert!(broken.word().starts_with("absent (IAudioPolicyConfig"));
        }
        assert_eq!(
            AppPolicyCheck::Works.word(),
            "available (IAudioPolicyConfig 21H2)"
        );
    }
}
