//! Sound through the Core Audio APIs: the endpoints from `IMMDeviceEnumerator`, volume, mute and
//! balance from `IAudioEndpointVolume`, the processes and per-app volume from each render
//! endpoint's sessions (`ISimpleAudioVolume`, `IChannelAudioVolume`), levels from
//! `IAudioMeterInformation` (the microphone's from a capture stream, run only while asked for), the
//! default device through the undocumented `IPolicyConfig`, and an app's own output device through
//! the undocumented `IAudioPolicyConfig` (listed by exe path in the same ledger as the volumes and
//! given back the same way). One worker thread in the multithreaded apartment owns every COM
//! object; the [`AudioSource`] methods send it jobs and wait for the answer, and the change
//! callbacks (on COM threads) send it a token. Every session volume changed is listed with what it
//! had ([`Ledger`]), in a file while the list is not empty, and given back when its tap ends,
//! unless the user changed it since: that change is kept ([`sessions::kept_write`] says when). An
//! app above 100 % also has it back while it plays nothing, its boost running or stopped for that
//! ([`LastPlayed`]), as Windows keeps that for the app's next run. What a crash or an app closed
//! mid-sound left is given back, or kept where changed since, when the app plays again while
//! Toolcrab runs. A volume above 100 % and an equalizer play through [`audio_boost`]. Nothing runs
//! in a test build. The rules live in [`super::audio_model`] and [`super::session_model`].

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ::windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use ::windows::Win32::Foundation::{
    E_ACCESSDENIED, E_NOINTERFACE, ERROR_NOT_FOUND, HMODULE, PROPERTYKEY,
};
use ::windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
    IAudioMeterInformation,
};
use ::windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIO_VOLUME_NOTIFICATION_DATA,
    AudioSessionDisconnectReason, AudioSessionState, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow,
    ERole, IAudioCaptureClient, IAudioClient, IAudioSessionControl, IAudioSessionControl2,
    IAudioSessionEvents, IAudioSessionEvents_Impl, IAudioSessionManager2,
    IAudioSessionNotification, IAudioSessionNotification_Impl, IChannelAudioVolume, IMMDevice,
    IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl, ISimpleAudioVolume,
    MMDeviceEnumerator, PKEY_AudioEndpoint_FormFactor, eCapture, eCommunications, eConsole,
    eMultimedia, eRender,
};
use ::windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PropVariantClear, PropVariantToStringAlloc, PropVariantToUInt32,
};
use ::windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use ::windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleHandleExW,
};
use ::windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use ::windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use ::windows::core::{BOOL, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, Ref, w};
use anyhow::{Context, Result, anyhow, bail, ensure};

use super::audio_boost::{self, Level, Link};
use super::audio_model::{
    self as model, AppPolicyCheck, ChoiceVerdict, DeviceRecord, PolicyCheck, RouteOutcome,
    SessionRecord,
};
use super::imaging::Com;
use super::session_model::{
    self as sessions, AppDevice, ChangedApps, HeldLevel, Hush, LastPlayed, Ledger, LeftWith,
    Lowering, Original, Playing, Restored, Written,
};
use crate::audio::{
    AudioProcess, AudioSide, AudioSnapshot, AudioSource, AudioWatch, BoostProblem, ControlState,
    DefaultDevice, DeviceControl, OnAudioUpdate, TapError, TapGain, TapMeter, VolumeTap,
    control_of, device_there, find_step, output_there, peak_of,
};
use crate::equalizer::EqCurve;
use crate::{Capability, Support, Unsupported, VolumesBack};

/// How long a caller waits for the worker's answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// While watching, the snapshot is also read this often, in case a notification was missed.
const POLL: Duration = Duration::from_secs(3);
/// How often the gains of the taps are applied and the levels are read while any runs.
const TICK: Duration = Duration::from_millis(20);
/// How long after a session volume is written the captured sound may still carry the volume
/// from before (measured 31–42 ms on build 26200): such blocks are not multiplied as quiet.
const SETTLE: Duration = Duration::from_millis(60);
/// From how long after a session volume is written a copy block, by its render queue, is surely
/// heard after the app at its old volume: the engine delays both alike (build 26200: the volume
/// 32–42 ms, a queued block 47–50 ms after its queue).
const GONE: Duration = Duration::from_millis(10);
/// How long a new boost's copy plays on top of the app before its sessions are lowered: about
/// as long as a first block takes to be heard, so the copy is heard when the app goes quiet.
const LEAD: Duration = Duration::from_millis(50);
/// The longest a new boost waits for its copy to play before its sessions are lowered anyway.
const MOST_LEAD: Duration = Duration::from_millis(250);
/// The context of Toolcrab's own session volume changes, so their notifications are ignored.
const OUR_CHANGE: GUID = GUID::from_u128(0x5c3a_9e1d_6f2b_4d7a_b1e8_0a4c_2f6d_8e93);
/// Whether a session's peak meter reads its sound after the session volume (measured on build
/// 26200: it reads before the session and the channel volumes).
const METER_AFTER_VOLUME: bool = false;

/// Set by a session callback when a session a boost lowered starts or stops playing, or another
/// process starts a session: while a boost runs, the worker reads the sessions at once rather
/// than after the wait for more notifications.
static PROMPT: AtomicBool = AtomicBool::new(false);
/// The pids of the volume taps' apps.
static TAPPED: audio_boost::PidSet = audio_boost::PidSet::new();
/// Set by a session callback when a tapped app starts a session (it plays at its own volume until a
/// tap holds it): the worker reads the sessions at once.
static NEW_TAPPED: AtomicBool = AtomicBool::new(false);

/// The output, the input, the mixer and the levels: always there, but never in a test build
/// (this crate's tests or feature `test-support`), so no test reads or changes the user's sound.
pub(crate) fn support() -> Support {
    if cfg!(any(test, feature = "test-support")) {
        Support::Absent
    } else {
        Support::Available
    }
}

/// The boost above 100 % and the per-app equalizer: where process loopback capture exists
/// (Windows build 20348 and later).
pub(crate) fn boost_support() -> Support {
    sessions::boost_support(support(), build_number())
}

/// The Windows build number from the registry (`None` when it cannot be read).
pub(crate) fn build_number() -> Option<u32> {
    registry_text(
        HKEY_LOCAL_MACHINE,
        w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
        w!("CurrentBuildNumber"),
    )?
    .trim()
    .parse()
    .ok()
}

/// The `Value`s of the microphone switches in Privacy & security that apply to a desktop app: for
/// the device, for the user, for desktop apps.
pub(crate) fn microphone_consent() -> [Option<String>; 3] {
    const STORE: &str =
        r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";
    let microphone = HSTRING::from(format!(r"{STORE}\microphone"));
    let desktop_apps = HSTRING::from(format!(r"{STORE}\microphone\NonPackaged"));
    [
        (HKEY_LOCAL_MACHINE, &microphone),
        (HKEY_CURRENT_USER, &microphone),
        (HKEY_CURRENT_USER, &desktop_apps),
    ]
    .map(|(root, key)| registry_text(root, PCWSTR(key.as_ptr()), w!("Value")))
}

/// The string value `value` of `key` under `root`, without its ending NULs; `None` when it is
/// not set or cannot be read.
fn registry_text(root: HKEY, key: PCWSTR, value: PCWSTR) -> Option<String> {
    let mut text = [0u16; 64];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: the buffer has room for `size` bytes; `key` and `value` are NUL-terminated
    // strings that outlive the call.
    unsafe {
        RegGetValueW(
            root,
            key,
            value,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&raw mut size),
        )
    }
    .ok()
    .ok()?;
    let units = (size as usize / 2).min(text.len());
    Some(
        String::from_utf16_lossy(&text[..units])
            .trim_end_matches('\0')
            .to_owned(),
    )
}

fn usable() -> bool {
    crate::capabilities().per_app_volume.usable()
}

pub(crate) fn source() -> Result<Box<dyn AudioSource>> {
    if !usable() {
        return Err(Unsupported("audio").into());
    }
    worker()?;
    Ok(Box::new(WindowsAudioSource))
}

/// Whether changed sessions are listed.
pub(crate) fn volumes_left() -> bool {
    ledger_file().is_some_and(|path| path.exists())
}

/// Starts the worker when an earlier run left changed app volumes, whose first look gives them back
/// to the apps with an open session, and tells which apps no tap holds are still listed after it.
///
/// Decision record: `docs/adr/0024-windows-audio-read-before-write.md`.
pub(crate) fn give_back_at_start() -> Result<VolumesBack> {
    let Some(file) = ledger_file().filter(|file| file.exists()) else {
        return Ok(VolumesBack::NothingLeft);
    };
    let text = std::fs::read_to_string(file).context("cannot read the changed app volumes")?;
    if Ledger::decode(&text).is_empty() {
        return Ok(VolumesBack::NothingLeft);
    }
    if !usable() {
        return Err(Unsupported("audio").into());
    }
    ask(|state| {
        let waiting = state.ledger.waiting(
            |session| !state.holds_app(session),
            |exe| !state.routes.contains_key(exe),
        );
        Ok(VolumesBack::except(waiting))
    })
}

/// Where the changed sessions are listed.
fn ledger_file() -> Option<PathBuf> {
    crate::app_dirs()
        .ok()
        .map(|dirs| dirs.state.join("audio").join("changed-sessions.json"))
}

/// The mute of the default device of `side`; absent in a test build, which never asks Windows.
pub(crate) fn current_mute(side: AudioSide) -> ControlState<bool> {
    if !usable() {
        return ControlState::Absent;
    }
    mute_answered(ask(move |state| {
        let found = found_device(side, state.default_endpoint(side));
        Ok(control_of(&found, |device| {
            let muted = endpoint_volume(device).and_then(|volume| mute_of(&volume));
            control_in(DeviceControl::Mute, muted)
        }))
    }))
}

/// The mute the worker `answered` with; a failure, with its cause logged, when it gave no answer.
fn mute_answered(answered: Result<ControlState<bool>>) -> ControlState<bool> {
    answered.unwrap_or_else(|error| {
        log::warn!("no answer from the audio thread: {error:#}");
        ControlState::Failed(unanswered(&error))
    })
}

/// Decision record: `docs/adr/0027-windows-undocumented-audio-policy.md`.
const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
/// GetMixFormat, GetDeviceFormat, ResetDeviceFormat, SetDeviceFormat, GetProcessingPeriod,
/// SetProcessingPeriod, GetShareMode, SetShareMode, GetPropertyValue, SetPropertyValue.
const SLOTS_BEFORE_SET_DEFAULT: usize = 10;
/// The `IUnknown` slots before those of [`SLOTS_BEFORE_SET_DEFAULT`].
const UNKNOWN_SLOTS: usize = 3;
/// How long the default read back may take to show a choice every call accepted before the
/// interface is taken as not working (well within [`ANSWER_TIMEOUT`]).
const CHOICE_SHOWS_WITHIN: Duration = Duration::from_secs(2);
const ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];

type SetDefaultEndpoint = unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT;

/// Choosing the default device (both pickers): where the audio is and `IPolicyConfig` checks out;
/// withdrawn for the run when the interface itself fails ([`State::set_default`]).
pub(crate) fn choice_support() -> Support {
    if support().usable() && policy_check() == PolicyCheck::Works {
        Support::Available
    } else {
        Support::Absent
    }
}

/// What `IPolicyConfig` looks like on this system, checked once on a thread of its own (the
/// caller may be a UI thread in another apartment); `None` in a test build, which never checks.
pub(crate) fn policy_report() -> Option<PolicyCheck> {
    support().usable().then(policy_check)
}

fn policy_check() -> PolicyCheck {
    static CHECKED: OnceLock<PolicyCheck> = OnceLock::new();
    *CHECKED.get_or_init(|| {
        check_apart("toolcrab-audio-policy", || {
            open_policy().map_or_else(|check| check, |_| PolicyCheck::Works)
        })
        .unwrap_or(PolicyCheck::NotChecked)
    })
}

/// Runs `check` on a thread of its own with COM in the multithreaded apartment and waits for it
/// (the caller may be a UI thread in another apartment); `None` when the thread or COM did not
/// start, or the check panicked.
fn check_apart<T: Send + 'static>(
    name: &str,
    check: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _com = Com::init().ok()?;
            Some(check())
        })
        .ok()?
        .join()
        .ok()
        .flatten()
}

/// A live `IPolicyConfig` and its `SetDefaultEndpoint`, or what is wrong with it. A changed
/// method order under the same interface id cannot be seen from here and may crash the call.
fn open_policy() -> Result<(IUnknown, SetDefaultEndpoint), PolicyCheck> {
    // SAFETY: plain values; COM is initialised on the calling thread.
    let client: IUnknown = unsafe { CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }
        .map_err(|_| PolicyCheck::NoClass)?;
    let mut raw: *mut c_void = std::ptr::null_mut();
    // SAFETY: `raw` receives an AddRef'ed `IPolicyConfig` pointer on success.
    unsafe { client.query(&POLICY_CONFIG, &mut raw) }
        .ok()
        .map_err(|_| PolicyCheck::NoInterface)?;
    if raw.is_null() {
        return Err(PolicyCheck::NoInterface);
    }
    // SAFETY: `raw` is a live COM object; taking it releases it once when dropped.
    let policy = unsafe { IUnknown::from_raw(raw) };
    let set_index = UNKNOWN_SLOTS + SLOTS_BEFORE_SET_DEFAULT;
    let table = checked_table(raw, set_index).ok_or(PolicyCheck::BadTable)?;
    // SAFETY: a non-null code pointer in the implementing module, in `SetDefaultEndpoint`'s slot.
    let set_default =
        unsafe { std::mem::transmute::<*const c_void, SetDefaultEndpoint>(*table.add(set_index)) };
    Ok((policy, set_default))
}

/// The method table of the live COM object `raw` when its slots `0..=last` all point into the
/// module of slot 0.
fn checked_table(raw: *mut c_void, last: usize) -> Option<*const *const c_void> {
    // SAFETY: a COM object starts with its vtable pointer.
    let table = unsafe { *(raw as *const *const *const c_void) };
    if table.is_null() {
        return None;
    }
    // SAFETY: the table has at least `IUnknown`'s three slots. A table shorter than `last` is
    // not caught: the reads past it land in the module's neighbouring data, often other method
    // tables that point into the same module. The check catches null and foreign slots.
    let slot = |index: usize| unsafe { *table.add(index) };
    let home = module_of(slot(0))?;
    (1..=last)
        .all(|index| module_of(slot(index)) == Some(home))
        .then_some(table)
}

/// The module whose image holds `address` (`None` for null or memory outside any module).
fn module_of(address: *const c_void) -> Option<usize> {
    if address.is_null() {
        return None;
    }
    let mut module = HMODULE::default();
    // SAFETY: only asks which loaded module contains the address; its count is not changed.
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(address.cast()),
            &raw mut module,
        )
    }
    .ok()?;
    (!module.is_invalid()).then_some(module.0 as usize)
}

/// Asks `IPolicyConfig` to make `id` the default endpoint for every role, as the Sound
/// settings do; the HRESULT of each role's call, or why the interface could not be used.
fn set_default_endpoint(id: &str) -> Result<Vec<i32>, PolicyCheck> {
    let (policy, set_default) = open_policy()?;
    let id = HSTRING::from(id);
    Ok(ROLES
        .iter()
        // SAFETY: `set_default` is `SetDefaultEndpoint` of `policy` (checked by `open_policy`);
        // `id` is NUL-terminated and outlives the call. No Rust code runs inside it.
        .map(|role| unsafe { set_default(policy.as_raw(), PCWSTR(id.as_ptr()), *role) }.0)
        .collect())
}

/// The runtime class whose activation factory is the interface.
///
/// Decision record: `docs/adr/0027-windows-undocumented-audio-policy.md`.
const APP_POLICY_CLASS: &str = "Windows.Media.Internal.AudioPolicyConfig";
/// The interface id of Windows 10 21H2 and later.
const APP_POLICY_21H2: GUID = GUID::from_u128(0xab3d4648_e242_459f_b02f_541c70306324);
/// The interface id of the builds before 21H2.
const APP_POLICY_BEFORE_21H2: GUID = GUID::from_u128(0x2a59116d_6c4f_45e0_a74f_707e3fef9258);
/// `SetPersistedDefaultAudioEndpoint`, after `IUnknown`, `IInspectable` and 19 methods.
const SET_PERSISTED_SLOT: usize = 25;
/// `GetPersistedDefaultAudioEndpoint`.
const GET_PERSISTED_SLOT: usize = 26;
/// `ClearAllPersistedApplicationDefaultEndpoints`: never called, as it would wipe the user's own
/// choices in the Sound settings; only checked to be in the table.
const CLEAR_ALL_PERSISTED_SLOT: usize = 27;
/// The roles an app's own device is set and given back for, as the Sound settings do.
const APP_ROLES: [ERole; 2] = [eConsole, eMultimedia];

#[link(name = "combase", kind = "raw-dylib")]
unsafe extern "system" {
    fn RoGetActivationFactory(
        class: *mut c_void,
        iid: *const GUID,
        factory: *mut *mut c_void,
    ) -> HRESULT;
}

type SetPersisted =
    unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, *mut c_void) -> HRESULT;
type GetPersisted =
    unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, *mut *mut c_void) -> HRESULT;

/// Playing one app on another output device: where the audio is and `IAudioPolicyConfig` checks
/// out; withdrawn for the run when the interface itself fails ([`State::route`]).
pub(crate) fn app_output_support() -> Support {
    if support().usable() && app_policy_check().works() {
        Support::Available
    } else {
        Support::Absent
    }
}

/// What `IAudioPolicyConfig` looks like on this system (see [`policy_report`]).
pub(crate) fn app_policy_report() -> Option<AppPolicyCheck> {
    support().usable().then(app_policy_check)
}

fn app_policy_check() -> AppPolicyCheck {
    static CHECKED: OnceLock<AppPolicyCheck> = OnceLock::new();
    *CHECKED.get_or_init(|| {
        check_apart("toolcrab-audio-app-policy", || {
            AppPolicy::open().map_or_else(|check| check, |policy| policy.check)
        })
        .unwrap_or(AppPolicyCheck::NotChecked)
    })
}

/// A live `IAudioPolicyConfig` factory and its methods. A changed method order under the same
/// interface id cannot be seen from here and may crash a call.
struct AppPolicy {
    factory: IUnknown,
    set: SetPersisted,
    get: GetPersisted,
    check: AppPolicyCheck,
}

impl AppPolicy {
    fn open() -> Result<Self, AppPolicyCheck> {
        let class = HSTRING::from(APP_POLICY_CLASS);
        let mut failed = AppPolicyCheck::NoClass;
        for (iid, check) in [
            (APP_POLICY_21H2, AppPolicyCheck::Works),
            (APP_POLICY_BEFORE_21H2, AppPolicyCheck::WorksBefore21H2),
        ] {
            let mut raw: *mut c_void = std::ptr::null_mut();
            // SAFETY: `class` outlives the call and is passed as the borrowed HSTRING it is;
            // `raw` receives an AddRef'ed pointer on success.
            let result = unsafe {
                RoGetActivationFactory(
                    std::mem::transmute_copy::<HSTRING, *mut c_void>(&class),
                    &raw const iid,
                    &raw mut raw,
                )
            };
            if result.is_err() || raw.is_null() {
                if result == E_NOINTERFACE {
                    failed = AppPolicyCheck::NoInterface;
                }
                continue;
            }
            // SAFETY: `raw` is a live COM object; taking it releases it once when dropped.
            let factory = unsafe { IUnknown::from_raw(raw) };
            let table =
                checked_table(raw, CLEAR_ALL_PERSISTED_SLOT).ok_or(AppPolicyCheck::BadTable)?;
            // SAFETY: non-null code pointers in the implementing module, in the slots of
            // `SetPersistedDefaultAudioEndpoint` and `GetPersistedDefaultAudioEndpoint`.
            let (set, get) = unsafe {
                (
                    std::mem::transmute::<*const c_void, SetPersisted>(
                        *table.add(SET_PERSISTED_SLOT),
                    ),
                    std::mem::transmute::<*const c_void, GetPersisted>(
                        *table.add(GET_PERSISTED_SLOT),
                    ),
                )
            };
            return Ok(Self {
                factory,
                set,
                get,
                check,
            });
        }
        Err(failed)
    }

    /// Sets process `pid`'s own render device per role (`devices` in [`APP_ROLES`] order, as
    /// [`model::render_endpoint_path`] gives it; "" is the system default); each call's HRESULT.
    fn set(&self, pid: u32, devices: &AppDevice) -> Vec<i32> {
        APP_ROLES
            .iter()
            .zip(devices)
            .map(|(role, device)| {
                let device = HSTRING::from(device.as_str());
                // SAFETY: `set` is `SetPersistedDefaultAudioEndpoint` of `factory` (checked by
                // `open`); `device` outlives the call and is passed borrowed. No Rust code runs
                // inside it.
                unsafe {
                    (self.set)(
                        self.factory.as_raw(),
                        pid,
                        eRender,
                        *role,
                        std::mem::transmute_copy::<HSTRING, *mut c_void>(&device),
                    )
                }
                .0
            })
            .collect()
    }

    /// Process `pid`'s own render device per role, or the HRESULT of the first call that failed.
    fn get(&self, pid: u32) -> Result<AppDevice, i32> {
        let mut devices = AppDevice::default();
        for (role, device) in APP_ROLES.iter().zip(&mut devices) {
            let mut raw: *mut c_void = std::ptr::null_mut();
            // SAFETY: `get` is `GetPersistedDefaultAudioEndpoint` of `factory` (checked by
            // `open`); `raw` receives null or an HSTRING the caller owns. No Rust code runs
            // inside it.
            let result =
                unsafe { (self.get)(self.factory.as_raw(), pid, eRender, *role, &raw mut raw) };
            // SAFETY: null or an owned HSTRING, taken once (and freed when dropped).
            let read = (!raw.is_null())
                .then(|| unsafe { std::mem::transmute::<*mut c_void, HSTRING>(raw) }.to_string());
            if result.is_err() {
                return Err(result.0);
            }
            *device = read.unwrap_or_default();
        }
        Ok(devices)
    }

    /// Sends process `pid` to device path `path` for every role and reads it back; one that
    /// is there already is not set again (a set can move the app's streams).
    fn route(&self, pid: u32, path: &str) -> model::RouteAnswer {
        let before = self.get(pid).map(Vec::from);
        let (set, read) = match before {
            Ok(read) if model::routed_to(&read, path) => (Vec::new(), Ok(read)),
            _ => (
                self.set(pid, &[path.to_owned(), path.to_owned()]),
                self.get(pid).map(Vec::from),
            ),
        };
        let failed = set.iter().any(|result| *result < 0) || read.is_err();
        model::RouteAnswer {
            gone: failed && super::apps::exe_path(pid).is_none(),
            set,
            read,
        }
    }
}

type Job = Box<dyn FnOnce(&mut State) + Send>;

enum Message {
    Job(Job),
    /// Something changed (from a COM callback).
    Changed,
}

/// The worker's queue, started at the first use.
fn worker() -> Result<&'static mpsc::Sender<Message>> {
    static WORKER: OnceLock<Result<mpsc::Sender<Message>, String>> = OnceLock::new();
    WORKER
        .get_or_init(start_worker)
        .as_ref()
        .map_err(|error| NoAnswer::NotRunning(error.clone()).into())
}

/// Why the worker did not answer a job.
#[derive(Debug, Clone, PartialEq, Eq)]
enum NoAnswer {
    /// It could not start or has ended, and is never started again in this run.
    NotRunning(String),
    /// It is still busy.
    Late,
}

impl NoAnswer {
    fn ended() -> Self {
        Self::NotRunning("the audio thread has ended".into())
    }
}

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning(why) => f.write_str(why),
            Self::Late => f.write_str("the audio system did not answer in time"),
        }
    }
}

impl std::error::Error for NoAnswer {}

/// Why a tap does not start or a mute is not known when the worker gave no answer for it.
fn unanswered(error: &anyhow::Error) -> TapError {
    match error.downcast_ref::<NoAnswer>() {
        Some(NoAnswer::NotRunning(_)) => TapError::NoAudioThread,
        Some(NoAnswer::Late) | None => TapError::Failed {
            step: "reach the audio thread",
            status: 0,
        },
    }
}

fn start_worker() -> Result<mpsc::Sender<Message>, String> {
    let (sender, messages) = mpsc::channel();
    let (ready, started) = mpsc::channel();
    let events = sender.clone();
    thread::Builder::new()
        .name("toolcrab-audio-com".into())
        .spawn(move || {
            let com = match Com::init() {
                Ok(com) => com,
                Err(error) => {
                    let _ = ready.send(Err(format!("{error:#}")));
                    return;
                }
            };
            // SAFETY: plain values; COM is initialised on this thread.
            let enumerator: ::windows::core::Result<IMMDeviceEnumerator> =
                unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) };
            match enumerator {
                Ok(enumerator) => {
                    let _ = ready.send(Ok(()));
                    run(State::new(enumerator, events, ledger_file()), &messages);
                }
                Err(error) => {
                    let _ = ready.send(Err(format!("the audio devices cannot be read: {error}")));
                }
            }
            drop(com);
        })
        .map_err(|error| format!("cannot start the audio thread: {error}"))?;
    started
        .recv()
        .map_err(|_| "the audio thread ended at start".to_string())??;
    Ok(sender)
}

/// Runs `job` on the worker and returns its answer.
fn ask<T: Send + 'static>(job: impl FnOnce(&mut State) -> Result<T> + Send + 'static) -> Result<T> {
    ask_or_undo(job, |_, _| {})
}

/// Like [`ask`]; when the caller stopped waiting before the answer was handed over, the worker
/// passes what `job` made to `undo` instead, so nothing is left without an owner.
fn ask_or_undo<T: Send + 'static>(
    job: impl FnOnce(&mut State) -> Result<T> + Send + 'static,
    undo: impl FnOnce(&mut State, T) + Send + 'static,
) -> Result<T> {
    let (reply, answer) = mpsc::channel();
    let settled = Arc::new(AtomicBool::new(false));
    let worker_settled = settled.clone();
    worker()?
        .send(Message::Job(Box::new(move |state| {
            let result = job(state);
            if worker_settled.swap(true, Ordering::SeqCst) {
                if let Ok(made) = result {
                    undo(state, made);
                }
            } else {
                let _ = reply.send(result);
            }
        })))
        .map_err(|_| NoAnswer::ended())?;
    wait_for_answer(&answer, &settled, ANSWER_TIMEOUT)
}

/// The worker's answer to a job; the first side to set `settled` decides whether it still counts.
/// A dropped sender means that the worker ended with the job.
fn wait_for_answer<T>(
    answer: &mpsc::Receiver<Result<T>>,
    settled: &AtomicBool,
    limit: Duration,
) -> Result<T> {
    match answer.recv_timeout(limit) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(NoAnswer::ended().into()),
        Err(mpsc::RecvTimeoutError::Timeout) if settled.swap(true, Ordering::SeqCst) => {
            answer.recv().map_err(|_| NoAnswer::ended())?
        }
        Err(mpsc::RecvTimeoutError::Timeout) => Err(NoAnswer::Late.into()),
    }
}

/// Like [`ask`], for a job that answers with a [`TapError`] and starts a tap, meter or level; one
/// the caller no longer waits for is ended at once.
fn ask_tap(
    job: impl FnOnce(&mut State) -> Result<(u64, Arc<TapMeter>), TapError> + Send + 'static,
) -> Result<(u64, Arc<TapMeter>), TapError> {
    ask_or_undo(
        move |state| Ok(job(state)),
        |state, started| {
            if let Ok((id, _)) = started {
                state.end(id);
            }
        },
    )
    .unwrap_or_else(|error| {
        log::warn!("no answer from the audio thread: {error:#}");
        Err(unanswered(&error))
    })
}

/// Decision record: `docs/adr/0023-windows-audio-hush.md`.
fn run(mut state: State, messages: &mpsc::Receiver<Message>) {
    state.refresh();
    let mut burst: Option<(Instant, Instant)> = None;
    let mut next_poll = Instant::now() + POLL;
    let mut next_tick = Instant::now();
    loop {
        state.give_back_due_routes(Instant::now());
        let watched =
            !state.watchers.is_empty() || !state.holds.is_empty() || !state.ledger.is_empty();
        let ticking = !state.holds.is_empty() || !state.levels.is_empty();
        let due = [
            watched.then(|| {
                burst.map_or(next_poll, |(first, last)| {
                    model::burst_deadline(first, last).min(next_poll)
                })
            }),
            ticking.then_some(next_tick),
            state
                .routes
                .values()
                .filter_map(|route| route.give_back_at)
                .min(),
        ]
        .into_iter()
        .flatten()
        .min();
        let message = match due {
            None => messages
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            Some(due) => messages.recv_timeout(due.saturating_duration_since(Instant::now())),
        };
        match message {
            Ok(Message::Job(job)) => job(&mut state),
            Ok(Message::Changed) => {
                let now = Instant::now();
                let prompt = PROMPT.swap(false, Ordering::SeqCst);
                let tapped = NEW_TAPPED.swap(false, Ordering::SeqCst);
                if tapped
                    || ((prompt || audio_boost::hush_pending())
                        && state.holds.values().any(|hold| hold.boost.is_some()))
                {
                    burst = None;
                    next_poll = now + POLL;
                    state.refresh();
                } else {
                    burst = Some((burst.map_or(now, |(first, _)| first), now));
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                if ticking && now >= next_tick {
                    state.tick(now);
                    next_tick = now + TICK;
                }
                let refresh_due = burst.map_or(next_poll, |(first, last)| {
                    model::burst_deadline(first, last).min(next_poll)
                });
                if watched && now >= refresh_due {
                    burst = None;
                    next_poll = now + POLL;
                    state.refresh();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// One session of a render endpoint, with the interfaces Toolcrab uses; its notifications are
/// registered while it is listed and unregistered when it is dropped.
struct Session {
    pid: u32,
    /// The id of the render endpoint the session is on.
    endpoint: String,
    state: i32,
    /// `GetSessionIdentifier`: the app and the device, the same across runs.
    identifier: String,
    control: IAudioSessionControl2,
    simple: ISimpleAudioVolume,
    channels: Option<IChannelAudioVolume>,
    meter: Option<IAudioMeterInformation>,
    events: Option<IAudioSessionEvents>,
    /// Whether a boosted tap holds it, shared with its notifications.
    boosted: Arc<AtomicBool>,
    /// The volumes the app starts with next time, as far as Toolcrab knows.
    left: RefCell<LeftWith>,
    /// What a tap last wrote on it, where a later change from outside is the app's own
    /// ([`sessions::kept_write`]).
    written: RefCell<Option<Written>>,
    /// The master volume it holds and since when.
    level: Cell<HeldLevel>,
}

impl Session {
    /// Decision record: `docs/adr/0023-windows-audio-hush.md`.
    fn new(
        control: IAudioSessionControl,
        endpoint: &str,
        events: &mpsc::Sender<Message>,
    ) -> Option<Self> {
        let control = control.cast::<IAudioSessionControl2>().ok()?;
        // SAFETY: a live session control; the string it returns is taken (and freed).
        let (identifier, pid) = unsafe {
            (
                take(control.GetSessionIdentifier().ok()?)?,
                control.GetProcessId().ok()?,
            )
        };
        let simple = control.cast::<ISimpleAudioVolume>().ok()?;
        let boosted = Arc::new(AtomicBool::new(audio_boost::is_boosted(pid)));
        let callback: IAudioSessionEvents = SessionEvents {
            events: events.clone(),
            pid,
            boosted: boosted.clone(),
        }
        .into();
        // SAFETY: a live session control and callback object.
        let registered = unsafe { control.RegisterAudioSessionNotification(&callback) }.is_ok();
        // Read after registering, so a change in between is not missed.
        // SAFETY: a live session control.
        let state = unsafe { control.GetState() }.map_or(model::SESSION_INACTIVE, |state| state.0);
        // SAFETY: a live session volume.
        let volume = unsafe { simple.GetMasterVolume() }.unwrap_or(1.0);
        Some(Self {
            pid,
            endpoint: endpoint.to_owned(),
            state,
            identifier,
            channels: control.cast().ok(),
            meter: control.cast().ok(),
            simple,
            events: registered.then_some(callback),
            boosted,
            left: RefCell::default(),
            written: RefCell::new(None),
            level: Cell::new(HeldLevel::new(volume, audio_boost::clock())),
            control,
        })
    }

    /// The master volume now, noted in `level`; one that cannot be read counts there as full.
    fn observe(&self) -> Option<f32> {
        // SAFETY: a live session volume.
        let volume = unsafe { self.simple.GetMasterVolume() }.ok();
        let mut level = self.level.get();
        level.hold(
            volume.unwrap_or(1.0),
            audio_boost::clock(),
            audio_boost::ticks(SETTLE),
        );
        self.level.set(level);
        volume
    }

    fn read(&self) -> Option<Original> {
        let volume = self.observe()?;
        Some(Original {
            volume: crate::clamp_volume(volume),
            channels: self.read_channels().unwrap_or_default(),
        })
    }

    fn read_channels(&self) -> Option<Vec<f32>> {
        let channels = self.channels.as_ref()?;
        // SAFETY: a live channel volume; each channel is below its count.
        unsafe {
            let count = channels.GetChannelCount().ok()?;
            (0..count)
                .map(|channel| channels.GetChannelVolume(channel).ok())
                .collect()
        }
    }

    /// Sets the master volume and, when given and the count fits, each channel's volume; only
    /// what differs is written, or all of it with `must_write`.
    fn set(&self, volume: f32, channel_levels: Option<&[f32]>, must_write: bool) -> bool {
        let same = self.observe() == Some(volume);
        let mut done = (same && !must_write) || {
            // SAFETY: a live session volume; our event context outlives the call.
            let written = unsafe { self.simple.SetMasterVolume(volume, &OUR_CHANGE) }.is_ok();
            self.observe();
            written
        };
        if let (Some(channels), Some(levels)) = (&self.channels, channel_levels) {
            let now = self.read_channels().unwrap_or_default();
            if now.len() == levels.len() {
                for (index, (&level, &was)) in levels.iter().zip(&now).enumerate() {
                    if must_write || level != was {
                        // SAFETY: a live channel volume; the channel is below its count.
                        done &=
                            unsafe { channels.SetChannelVolume(index as u32, level, &OUR_CHANGE) }
                                .is_ok();
                    }
                }
            }
        }
        let expired = self.expired();
        self.left
            .borrow_mut()
            .wrote(volume, channel_levels, done && !expired);
        done
    }

    /// Whether it expired by now, read from the session; one that cannot be read counts as such.
    fn expired(&self) -> bool {
        // SAFETY: a live session control.
        unsafe { self.control.GetState() }.map_or(true, |state| state.0 == model::SESSION_EXPIRED)
    }

    /// Whether setting it to `volumes` changes nothing, as far as known ([`LeftWith::stays`]).
    fn stays(&self, volumes: &Original) -> bool {
        self.left.borrow().stays(volumes.volume, &volumes.channels)
    }

    /// Gives `original` back, with `must_write` also where the session has it already.
    fn restore(&self, original: &Original, must_write: bool) -> Restored {
        self.written.replace(None);
        let channels = (!original.channels.is_empty()).then_some(original.channels.as_slice());
        let done = self.set(original.volume, channels, must_write);
        Restored {
            own: self.left.borrow().is(original),
            wrote: must_write && done,
            open: !self.expired(),
        }
    }

    /// Writes `write`, or gives `original` back when it is `None`, as [`sessions::session_write`]
    /// says for a tap (`relative` or not) that goes on; `idle`: no session of its app plays.
    /// `must_write`: also where the session has them already.
    fn write(
        &self,
        original: &Original,
        write: Option<Written>,
        relative: bool,
        idle: bool,
        must_write: bool,
    ) -> bool {
        let volumes = write.as_ref().map_or(original, |write| &write.volumes);
        let channels = &volumes.channels;
        let done = self.set(
            volumes.volume,
            (!channels.is_empty()).then_some(channels.as_slice()),
            must_write,
        );
        self.written.replace(
            done.then(|| sessions::kept_write(original, write, relative, idle))
                .flatten(),
        );
        done
    }

    fn peak(&self) -> Option<f32> {
        // SAFETY: a live meter.
        self.meter
            .as_ref()
            .and_then(|meter| unsafe { meter.GetPeakValue() }.ok())
    }

    fn live(&self) -> bool {
        self.state != model::SESSION_EXPIRED
    }

    /// Whether it plays now, read from the session rather than the last refresh (an app's old
    /// session goes idle as its stream moves, with no refresh in between).
    fn playing(&self) -> bool {
        // SAFETY: a live session control.
        unsafe { self.control.GetState() }.map_or(self.state, |state| state.0)
            == model::SESSION_ACTIVE
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(callback) = &self.events {
            // SAFETY: unregisters the callback `new` registered.
            let _ = unsafe { self.control.UnregisterAudioSessionNotification(callback) };
        }
    }
}

/// The session notification of one render endpoint; unregistered when dropped.
struct Endpoint {
    manager: IAudioSessionManager2,
    callback: IAudioSessionNotification,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        // SAFETY: unregisters the callback registered when this was made.
        let _ = unsafe { self.manager.UnregisterSessionNotification(&self.callback) };
    }
}

/// An app (exe) the taps sent to another device: the taps that hold the route (the last one to
/// route it chose the device), the processes it was set for, and, once no tap holds it, when it is
/// given back ([`sessions::route_give_back_at`]) unless a new tap routes it first.
#[derive(Default)]
struct RouteClaim {
    owners: BTreeSet<u64>,
    pids: BTreeSet<u32>,
    give_back_at: Option<Instant>,
}

/// A session a tap changed: which tap holds it, and what it had before.
struct Claim {
    owner: u64,
    identifier: String,
    original: Original,
}

/// A volume tap or a passive meter on some processes.
struct Hold {
    pids: Vec<u32>,
    /// When its copy is silent, over all its boosts.
    hush: Arc<Hush>,
    meter: Arc<TapMeter>,
    /// A volume tap (else it only measures).
    volume: bool,
    /// The volume its sessions had before it ([`sessions::loudest_own`]), as last applied.
    own: f32,
    /// What its sessions were last written for (`None`: apply on the next tick).
    applied: Option<Playing>,
    boost: Option<Boost>,
    /// After a boost failed or ended by itself: when it may be tried again.
    boost_retry_at: Option<Instant>,
    /// Why that boost failed or ended; the meter shows it while [`sessions::shown_boost_problem`].
    boost_problem: Option<BoostProblem>,
    /// The output id the tap sends its apps to (`None`: they play where they play).
    routed: Option<String>,
    /// When it sent them there; `None` when they were there already.
    moved_at: Option<Instant>,
    /// Since when its apps' sound may be moving between devices ([`sessions::MOVE_SETTLE`]).
    unsettled: Option<Instant>,
    /// When its apps last played: its boost and captures run only until a while after that.
    last_played: LastPlayed,
    /// The captures that only feed the spectrum while not boosted.
    sampling: Option<Sampling>,
    /// When those last failed to start or were found ended.
    sampling_failed: Option<Instant>,
    /// The failure to start them that is in the log ([`sessions::sampling_failure_line`]).
    sampling_logged: Option<TapError>,
}

impl Hold {
    fn new(pids: Vec<u32>, hush: Hush, meter: Arc<TapMeter>, volume: bool) -> Self {
        Self {
            pids,
            hush: Arc::new(hush),
            meter,
            volume,
            own: 1.0,
            applied: None,
            boost: None,
            boost_retry_at: None,
            boost_problem: None,
            routed: None,
            moved_at: None,
            unsettled: None,
            last_played: LastPlayed::default(),
            sampling: None,
            sampling_failed: None,
            sampling_logged: None,
        }
    }

    /// Whether it is a volume tap whose gain or equalizer asks for a boost that `can_boost`.
    fn wants_boost(&self, can_boost: bool) -> bool {
        let TapGain { gain, relative, .. } = self.meter.level();
        let gain = sessions::heard_gain(gain, relative, self.own);
        self.volume && sessions::boosted(gain, &self.meter.equalizer().1, can_boost)
    }

    /// Notes at `now` that its boost could not start or stopped (`error`; `None`: its capture
    /// ended), so it waits before the next try and the meter can say why.
    fn boost_failed(&mut self, error: Option<&TapError>, now: Instant) {
        self.boost_retry_at =
            Some(now + error.map_or(sessions::BOOST_RETRY, sessions::boost_retry));
        self.boost_problem =
            error.map_or(Some(BoostProblem::CaptureFailed), sessions::boost_problem);
        if error.is_some_and(sessions::settling) {
            self.unsettled.get_or_insert(now);
        }
    }
}

/// Captures of process trees that play nothing.
struct Sampling {
    roots: Vec<u32>,
    links: Vec<Link>,
}

/// Where a boost captures and plays: the roots of its process trees and the output endpoint.
#[derive(PartialEq)]
struct Plan {
    roots: Vec<u32>,
    endpoint: String,
}

/// A running boost: the captures and the session volumes they were taken at.
struct Boost {
    links: Vec<Link>,
    plan: Plan,
    level: Arc<Level>,
    started: Instant,
    /// Whether `level` has the volume its sessions were lowered to.
    lowered: bool,
}

impl Boost {
    /// Silences and stops the playback and keeps the captures; `None` (all stopped) when one
    /// did not confirm. Either way nothing plays multiplied once it returns.
    fn into_sampling(mut self) -> Option<Sampling> {
        self.level.silence();
        let links = std::mem::take(&mut self.links);
        let roots = std::mem::take(&mut self.plan.roots);
        links
            .iter()
            .all(Link::quiet)
            .then_some(Sampling { roots, links })
    }
}

impl Drop for Boost {
    fn drop(&mut self) {
        self.level.silence();
    }
}

enum DeviceLevel {
    Output(IAudioMeterInformation),
    Input(InputCapture),
}

/// A capture of the default input, read only for its level; stopped when dropped.
struct InputCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl Drop for InputCapture {
    fn drop(&mut self) {
        // SAFETY: a live client.
        let _ = unsafe { self.client.Stop() };
    }
}

impl InputCapture {
    fn start(device: &IMMDevice) -> Result<Self, TapError> {
        const OPEN: &str = "open the microphone";
        let format = audio_boost::format();
        // SAFETY: plain values.
        let client: IAudioClient =
            unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(no_capture(OPEN))?;
        // SAFETY: a live client; the format outlives the call.
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                1_000_000,
                0,
                &raw const format,
                None,
            )
        }
        .map_err(no_capture(OPEN))?;
        // SAFETY: a live, initialised client.
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(no_capture(OPEN))?;
        // SAFETY: as above.
        unsafe { client.Start() }.map_err(no_capture("start the microphone"))?;
        Ok(Self { client, capture })
    }

    /// The peak of every packet waiting; the packets are dropped.
    fn drain(&self) -> f32 {
        let mut peak = 0.0f32;
        // SAFETY: a live capture client; each packet is released after it is read.
        unsafe {
            while self.capture.GetNextPacketSize().is_ok_and(|size| size > 0) {
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags) = (0u32, 0u32);
                if self
                    .capture
                    .GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !data.is_null() {
                    let samples = std::slice::from_raw_parts(
                        data as *const f32,
                        frames as usize * audio_boost::CHANNELS,
                    );
                    peak = peak.max(peak_of(samples));
                }
                if self.capture.ReleaseBuffer(frames).is_err() {
                    break;
                }
            }
        }
        peak
    }
}

/// Every COM object, on the worker thread only.
struct State {
    enumerator: IMMDeviceEnumerator,
    events: mpsc::Sender<Message>,
    watchers: Vec<(u64, OnAudioUpdate)>,
    next_watch: u64,
    listening: Option<Listening>,
    /// The snapshot pushed last, so an unchanged one is not pushed again.
    last: Option<AudioSnapshot>,
    /// The sessions of the active render endpoints by instance identifier, as last read.
    sessions: BTreeMap<String, Session>,
    endpoints: BTreeMap<String, Endpoint>,
    /// The taps and meters by id, and the device levels (ids from the same count).
    holds: BTreeMap<u64, Hold>,
    levels: BTreeMap<u64, (Arc<TapMeter>, DeviceLevel)>,
    next_id: u64,
    /// The sessions the taps changed, by instance identifier.
    claims: BTreeMap<String, Claim>,
    /// The apps the taps sent to another device, by [`sessions::route_key`].
    routes: BTreeMap<String, RouteClaim>,
    ledger: Ledger,
    ledger_file: Option<PathBuf>,
    /// When the ledger notes the volumes the taps set ([`State::note_left`]); `None`: it did.
    note_at: Option<Instant>,
    can_boost: bool,
    /// The apps whose hush was taken from [`audio_boost`] and whose volumes were not applied again
    /// yet.
    catching_up: ChangedApps,
    /// The pids last told to [`audio_boost::set_boosted`].
    boosted_pids: Vec<u32>,
    /// The pids last put in [`TAPPED`].
    tapped_pids: Vec<u32>,
}

impl State {
    /// Starts with the ledger kept in `ledger_file`; `None`: an empty one that is never saved.
    fn new(
        enumerator: IMMDeviceEnumerator,
        events: mpsc::Sender<Message>,
        ledger_file: Option<PathBuf>,
    ) -> Self {
        let ledger = ledger_file
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| Ledger::decode(&text))
            .unwrap_or_default();
        Self {
            enumerator,
            events,
            watchers: Vec::new(),
            next_watch: 0,
            listening: None,
            last: None,
            sessions: BTreeMap::new(),
            endpoints: BTreeMap::new(),
            holds: BTreeMap::new(),
            levels: BTreeMap::new(),
            next_id: 0,
            claims: BTreeMap::new(),
            routes: BTreeMap::new(),
            ledger,
            ledger_file,
            note_at: None,
            can_boost: boost_support().usable(),
            catching_up: ChangedApps::default(),
            boosted_pids: Vec::new(),
            tapped_pids: Vec::new(),
        }
    }

    fn default_endpoint(&self, side: AudioSide) -> ::windows::core::Result<IMMDevice> {
        // SAFETY: plain values.
        unsafe {
            self.enumerator
                .GetDefaultAudioEndpoint(flow(side), eConsole)
        }
    }

    fn default_device(&self, side: AudioSide) -> Result<IMMDevice> {
        device_there(side, found_device(side, self.default_endpoint(side)))
    }

    /// The endpoint volume of the default device of `side`, which holds its `control`.
    fn default_volume(
        &self,
        side: AudioSide,
        control: DeviceControl,
    ) -> Result<IAudioEndpointVolume> {
        let device = self.default_device(side)?;
        control.there(side, control_in(control, endpoint_volume(&device)))
    }

    /// The default device of `side` as a snapshot names it.
    fn default_named(&self, side: AudioSide) -> DefaultDevice {
        let found = found_device(side, self.default_endpoint(side));
        named(side, found, |device| {
            // SAFETY: a live device; the string it returns is taken (and freed) at once.
            unsafe { device.GetId() }.map(take)
        })
    }

    /// The active devices of `side`, and its default one.
    fn records(&self, side: AudioSide) -> Result<(Vec<DeviceRecord>, DefaultDevice)> {
        let default = self.default_named(side);
        let mut records = Vec::new();
        for device in self.active(flow(side))? {
            let Some(id) = device_id(&device) else {
                continue;
            };
            let is_default = default.uid() == Some(id.as_str());
            let endpoint = is_default.then(|| endpoint_volume(&device));
            // SAFETY: plain values.
            let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok();
            records.push(DeviceRecord {
                id,
                name: store
                    .as_ref()
                    .and_then(|store| property(store, &PKEY_Device_FriendlyName, text_of))
                    .filter(|name| !name.is_empty()),
                form_factor: store
                    .as_ref()
                    .and_then(|store| property(store, &PKEY_AudioEndpoint_FormFactor, number_of)),
                is_default,
                volume: control_state(DeviceControl::Volume, endpoint.as_ref(), |volume| {
                    // SAFETY: a live endpoint volume.
                    unsafe { volume.GetMasterVolumeLevelScalar() }
                }),
                muted: control_state(DeviceControl::Mute, endpoint.as_ref(), mute_of),
            });
        }
        Ok((records, default))
    }

    fn active(&self, flow: EDataFlow) -> Result<Vec<IMMDevice>> {
        // SAFETY: plain values.
        let collection = unsafe {
            self.enumerator
                .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
        }
        .context("the audio devices cannot be listed")?;
        // SAFETY: a live collection; each index is below its count.
        let count = unsafe { collection.GetCount() }?;
        Ok((0..count)
            .filter_map(|index| unsafe { collection.Item(index) }.ok())
            .collect())
    }

    /// Reads the sessions of every active render endpoint again: new ones are added (with their
    /// notifications), gone and expired ones dropped, the others keep their objects. When the last
    /// session of an app that a tap holds is gone, the app's open ones that no tap took yet get
    /// their volume before its entry goes; it stays for those a live tap takes next.
    ///
    /// Decision record: `docs/adr/0024-windows-audio-read-before-write.md`.
    fn read_sessions(&mut self) -> Result<()> {
        let mut found = BTreeMap::new();
        let mut endpoints = BTreeMap::new();
        for device in self.active(eRender)? {
            let Some(id) = device_id(&device) else {
                continue;
            };
            let endpoint = match self.endpoints.remove(&id) {
                Some(endpoint) => endpoint,
                None => {
                    // SAFETY: plain values; a missing session manager leaves the endpoint out.
                    let Ok(manager) =
                        (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) })
                    else {
                        continue;
                    };
                    let callback: IAudioSessionNotification =
                        NewSessions(self.events.clone()).into();
                    // SAFETY: a live session manager and callback object.
                    if unsafe { manager.RegisterSessionNotification(&callback) }.is_err() {
                        continue;
                    }
                    Endpoint { manager, callback }
                }
            };
            // SAFETY: a live session manager.
            if let Ok(list) = unsafe { endpoint.manager.GetSessionEnumerator() } {
                // SAFETY: a live enumerator; each index is below its count.
                let count = unsafe { list.GetCount() }.unwrap_or(0);
                for index in 0..count {
                    let Ok(control) = (unsafe { list.GetSession(index) }) else {
                        continue;
                    };
                    let Some(instance) = control
                        .cast::<IAudioSessionControl2>()
                        .ok()
                        .and_then(|control| unsafe { control.GetSessionInstanceIdentifier() }.ok())
                        .and_then(take)
                    else {
                        continue;
                    };
                    let session = match self.sessions.remove(&instance) {
                        Some(mut known) => {
                            // SAFETY: a live session control.
                            if let Ok(state) = unsafe { known.control.GetState() } {
                                known.state = state.0;
                            }
                            known
                        }
                        None => match Session::new(control, &id, &self.events) {
                            Some(session) => session,
                            None => continue,
                        },
                    };
                    if session.live() {
                        found.insert(instance, session);
                    } else {
                        self.sessions.insert(instance, session);
                    }
                }
            }
            endpoints.insert(id, endpoint);
        }
        let gone: Vec<(String, bool)> = self
            .sessions
            .iter()
            .filter_map(|(instance, gone)| {
                let claim = self.claims.get(instance)?;
                let own = gone.left.borrow().is(&claim.original);
                Some((claim.identifier.clone(), own))
            })
            .collect();
        self.sessions = found;
        self.endpoints = endpoints;
        self.claims
            .retain(|instance, _| self.sessions.contains_key(instance));
        let mut ended: Vec<(String, bool)> = gone
            .into_iter()
            .map(|(identifier, own)| self.ledger.closed(&identifier, own))
            .collect();
        let last = sessions::last_closed(&ended, |id| self.holds_app(id));
        let (given, awaited) = self.give_back_never_held(&last);
        ended.extend(given);
        self.forget_ended(&ended, &awaited);
        Ok(())
    }

    fn processes(&self) -> Vec<AudioProcess> {
        let records: Vec<SessionRecord> = self
            .sessions
            .values()
            .map(|session| SessionRecord {
                pid: session.pid,
                state: session.state,
            })
            .collect();
        model::processes(&records, process_name)
    }

    fn snapshot(&self) -> Result<AudioSnapshot> {
        let (outputs, output) = self.records(AudioSide::Output)?;
        let (inputs, input) = self.records(AudioSide::Input)?;
        Ok(model::snapshot(
            (&outputs, output),
            (&inputs, input),
            self.processes(),
        ))
    }

    /// Reads the sessions again, lets every tap take its new sessions, gives back what a crashed
    /// run left, puts the taps' volumes back where they were changed from outside (a change of a
    /// relative tap's or of an idle app that waits at its own volume is kept as the app's own), and
    /// pushes the snapshot when it changed.
    fn refresh(&mut self) {
        self.take_hush();
        let read = self.read_sessions();
        if read.is_ok() {
            self.reapply();
            self.give_back_left_over();
            self.caught_up();
        }
        if !self.watchers.is_empty() {
            self.publish(read);
        }
    }

    /// Lets every tap take its new sessions and writes all their volumes again, the boosts that
    /// must stop first ([`sessions::apply_order`]).
    fn reapply(&mut self) {
        let copied = |hold: &Hold| hold.boost.is_some();
        let ids: Vec<u64> = if self.holds.values().any(copied) {
            let playing: Vec<u32> = self.sessions.values().map(|session| session.pid).collect();
            let parents = super::processes::parent_pids();
            sessions::apply_order(
                self.holds
                    .iter()
                    .map(|(&id, hold)| (id, copied(hold).then_some(hold.pids.as_slice()))),
                &playing,
                |pid| parents.get(&pid).copied(),
                std::process::id(),
            )
        } else {
            self.holds.keys().copied().collect()
        };
        for id in ids {
            self.claim(id);
            self.apply(id, Instant::now(), true);
        }
    }

    fn watch(&mut self, on_update: OnAudioUpdate) -> u64 {
        if self.listening.is_none() {
            self.listening = Listening::start(&self.enumerator, &self.events);
        }
        let update = self.read_sessions().and_then(|()| self.snapshot());
        if let Ok(snapshot) = &update {
            self.follow(snapshot);
        }
        on_update(copy(&update));
        self.next_watch += 1;
        self.watchers.push((self.next_watch, on_update));
        self.next_watch
    }

    fn unwatch(&mut self, id: u64) {
        self.watchers.retain(|(watch, _)| *watch != id);
        if self.watchers.is_empty() {
            self.listening = None;
            self.last = None;
        }
    }

    /// Pushes the snapshot to every watcher when it changed.
    fn publish(&mut self, read: Result<()>) {
        let update = read.and_then(|()| self.snapshot());
        match &update {
            Ok(snapshot) => {
                self.follow(snapshot);
                if self.last.as_ref() == Some(snapshot) {
                    return;
                }
                self.last = Some(snapshot.clone());
            }
            Err(_) => self.last = None,
        }
        for (_, on_update) in &self.watchers {
            on_update(copy(&update));
        }
    }

    /// Listens to the volume and mute of the default devices `snapshot` names.
    fn follow(&mut self, snapshot: &AudioSnapshot) {
        let Some(listening) = &mut self.listening else {
            return;
        };
        let wanted = [snapshot.default_output.uid(), snapshot.default_input.uid()];
        for (followed, wanted) in listening.volumes.iter_mut().zip(wanted) {
            if followed.as_ref().map(|followed| followed.id.as_str()) != wanted {
                *followed =
                    wanted.and_then(|id| Followed::start(&self.enumerator, id, &self.events));
            }
        }
    }

    fn save_ledger(&self) {
        let Some(path) = &self.ledger_file else {
            return;
        };
        if self.ledger.is_empty() {
            let _ = std::fs::remove_file(path);
        } else if let Err(error) =
            crate::owner_only::write_atomically(path, self.ledger.encode().as_bytes())
        {
            log::error!("cannot keep the changed app volumes: {error:#}");
        }
    }

    /// Before a tap sets other volumes on sessions with the identifiers `changing`.
    fn unnote(&mut self, changing: &[String]) {
        if changing.is_empty() {
            return;
        }
        self.note_at = Some(Instant::now() + sessions::NOTE_SETTLE);
        let mut noted = false;
        for identifier in changing {
            noted |= self.ledger.unnote(identifier);
        }
        if noted {
            self.save_ledger();
        }
    }

    /// Notes in the ledger what the taps' sessions were left at, once that is due at `now`.
    fn note_left(&mut self, now: Instant) {
        if self.note_at.is_none_or(|at| now < at) {
            return;
        }
        self.note_at = None;
        let held: BTreeSet<&str> = self
            .claims
            .values()
            .map(|claim| claim.identifier.as_str())
            .collect();
        let mut noted = false;
        for identifier in held {
            let left: Vec<LeftWith> = self
                .sessions
                .values()
                .filter(|session| session.identifier == identifier)
                .map(|session| session.left.borrow().clone())
                .collect();
            noted |= self
                .ledger
                .note(identifier, left.iter().map(LeftWith::volumes));
        }
        if noted {
            self.save_ledger();
        }
    }

    /// Gives every listed session no tap holds what it had ([`Ledger::give_back`]), and forgets it.
    ///
    /// Decision record: `docs/adr/0024-windows-audio-read-before-write.md`.
    fn give_back_left_over(&mut self) {
        let held: BTreeSet<&str> = self
            .claims
            .values()
            .map(|claim| claim.identifier.as_str())
            .collect();
        let mut given = Vec::new();
        for id in self.ledger.ids() {
            if held.contains(id.as_str()) {
                continue;
            }
            let give_back = |session: &Session| {
                let volumes = self.ledger.give_back(&id, session.read().as_ref());
                volumes.is_some_and(|volumes| session.restore(&volumes, true).settles())
            };
            let found: Vec<&Session> = self
                .sessions
                .values()
                .filter(|session| session.identifier == id)
                .collect();
            if !found.is_empty() && found.into_iter().all(give_back) {
                given.push(id);
            }
        }
        let mut changed = !given.is_empty();
        for id in &given {
            self.ledger.remove(id);
        }
        changed |= self.give_back_left_over_routes();
        if changed {
            self.save_ledger();
        }
    }

    /// Gives every listed app no tap routes its own device back, once one of its processes
    /// plays (a live process is needed); true when the list changed.
    fn give_back_left_over_routes(&mut self) -> bool {
        let left: BTreeSet<String> = self
            .ledger
            .route_exes()
            .into_iter()
            .filter(|exe| !self.routes.contains_key(exe))
            .collect();
        if left.is_empty() {
            return false;
        }
        let mut found: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        for session in self.sessions.values() {
            if let Some(exe) =
                super::apps::exe_path(session.pid).map(|exe| sessions::route_key(&exe))
                && left.contains(&exe)
            {
                found.entry(exe).or_default().insert(session.pid);
            }
        }
        if found.is_empty() {
            return false;
        }
        let Ok(policy) = AppPolicy::open() else {
            return false;
        };
        let mut changed = false;
        for (exe, pids) in found {
            let Some(had) = self.ledger.route(&exe).cloned() else {
                continue;
            };
            if gave_back(&policy, pids, &had) {
                changed |= self.ledger.remove_route(&exe);
            }
        }
        changed
    }

    /// Lets hold `id` take every live session of its processes, keeping what each had
    /// ([`Ledger::claim`]). A boost of an older hold that loses a session to it stops.
    fn claim(&mut self, id: u64) {
        let Some(hold) = self.holds.get(&id) else {
            return;
        };
        if !hold.volume {
            return;
        }
        let pids = hold.pids.clone();
        let mut new = Vec::new();
        let mut taken = false;
        let mut claimed = false;
        let mut superseded = BTreeSet::new();
        for (instance, session) in &self.sessions {
            if !pids.contains(&session.pid) {
                continue;
            }
            match self.claims.get_mut(instance) {
                Some(claim) if claim.owner == id => {}
                Some(claim) if claim.owner < id => {
                    superseded.insert(claim.owner);
                    claim.owner = id;
                    taken = true;
                }
                Some(_) => {}
                None => {
                    let found = session.read();
                    if let Some(found) = &found {
                        session.left.borrow_mut().found(found.clone());
                    }
                    session.written.replace(None);
                    new.push((instance.clone(), session.identifier.clone(), found));
                }
            }
        }
        let found = new
            .iter()
            .map(|(_, identifier, found)| (identifier.clone(), found.clone()))
            .collect();
        for ((instance, identifier, _), original) in new.into_iter().zip(self.ledger.claim(found)) {
            let Some(original) = original else {
                continue;
            };
            self.claims.insert(
                instance,
                Claim {
                    owner: id,
                    identifier,
                    original,
                },
            );
            claimed = true;
        }
        if claimed {
            self.save_ledger();
        }
        taken |= claimed;
        if taken {
            self.note_at = Some(Instant::now() + sessions::NOTE_SETTLE);
            if let Some(hold) = self.holds.get_mut(&id) {
                hold.applied = None;
            }
        }
        for older in superseded {
            if let Some(hold) = self.holds.get_mut(&older) {
                hold.boost = None;
                hold.applied = None;
            }
        }
    }

    fn held(&self, id: u64) -> impl Iterator<Item = (&Session, &Claim)> {
        self.claims
            .iter()
            .filter(move |(_, claim)| claim.owner == id)
            .filter_map(|(instance, claim)| Some((self.sessions.get(instance)?, claim)))
    }

    /// The loudest hold `id`'s sessions may be captured at now ([`sessions::volume_before`]).
    fn volume_before(&self, id: u64) -> f32 {
        sessions::volume_before(
            self.held(id).map(|(session, _)| session.level.get()),
            audio_boost::clock(),
            audio_boost::ticks(SETTLE),
        )
    }

    /// Whether the streams of hold `id`'s apps may run at `now` ([`LastPlayed`]).
    fn streams_run(&mut self, id: u64, now: Instant) -> bool {
        let Some(hold) = self.holds.get_mut(&id) else {
            return false;
        };
        let playing = self
            .sessions
            .values()
            .filter(|session| hold.pids.contains(&session.pid))
            .map(Session::playing);
        hold.last_played.streams_run(playing, now)
    }

    /// Takes the pending hushes before the sessions are read and their volumes applied again.
    fn take_hush(&mut self) {
        let taken = audio_boost::take_hush(self.holds.values().map(|hold| &*hold.hush));
        self.catching_up.add(taken);
    }

    /// Applies the volumes of every tap again if a taken hush waits for that, then lets the hushed
    /// copies play. The sessions must have been read since the hush was taken.
    ///
    /// Decision record: `docs/adr/0023-windows-audio-hush.md`.
    fn catch_up(&mut self) {
        if !self.catching_up.is_empty() {
            self.reapply();
            self.caught_up();
        }
    }

    /// Lets the hushed copies play again, from the blocks that carry the volumes just applied.
    fn caught_up(&mut self) {
        std::mem::take(&mut self.catching_up).release(
            self.holds.values().map(|hold| &*hold.hush),
            audio_boost::clock() + audio_boost::ticks(SETTLE),
        );
    }

    /// Tells the session callbacks the pids of the apps that are boosted or about to be, and
    /// of the apps a volume tap holds.
    fn publish_pids(&mut self) {
        let pids_of = |wanted: &dyn Fn(&Hold) -> bool| {
            let mut pids: Vec<u32> = self
                .holds
                .values()
                .filter(|hold| wanted(hold))
                .flat_map(|hold| hold.pids.iter().copied())
                .collect();
            pids.sort_unstable();
            pids.dedup();
            pids
        };
        let boosted = pids_of(&|hold| hold.wants_boost(self.can_boost));
        let tapped = pids_of(&|hold| hold.volume);
        if boosted != self.boosted_pids {
            audio_boost::set_boosted(&boosted);
            self.boosted_pids = boosted;
        }
        if tapped != self.tapped_pids {
            TAPPED.set(&tapped);
            self.tapped_pids = tapped;
        }
    }

    /// Brings hold `id`'s sessions and boost in line with its gain, balance and equalizer (a
    /// running boost follows a new curve by itself); `force` writes the volumes even when they did
    /// not change (one may have been changed from outside). An app that plays nothing has no boost
    /// and waits at the volume it has without one, above 100 % at its own.
    ///
    /// Decision record: `docs/adr/0022-windows-audio-boost-order.md`.
    /// Decision record: `docs/adr/0023-windows-audio-hush.md`.
    /// Decision record: `docs/adr/0024-windows-audio-read-before-write.md`.
    fn apply(&mut self, id: u64, now: Instant, force: bool) {
        let Some(hold) = self.holds.get(&id) else {
            return;
        };
        if !hold.volume {
            return;
        }
        if self.held(id).next().is_none() {
            if let Some(hold) = self.holds.get_mut(&id) {
                hold.boost = None;
                hold.applied = None;
            }
            return;
        }
        let streams_run = self.streams_run(id, now);
        let Some(hold) = self.holds.get(&id) else {
            return;
        };
        let TapGain {
            gain,
            relative,
            balance,
        } = hold.meter.level();
        let retry_wait = hold.boost_retry_at.is_some_and(|at| now < at);
        let dead = hold
            .boost
            .as_ref()
            .is_some_and(|boost| boost.links.iter().any(|link| !link.alive()));
        let (boosted, resting) = sessions::boost_state(
            hold.wants_boost(self.can_boost),
            streams_run,
            hold.boost.is_some() || !retry_wait,
        );
        let next = Playing {
            gain,
            balance,
            relative,
            boosted,
            resting,
            own: hold.own,
        };
        let leading = sessions::leading(
            hold.boost.as_ref().map(|boost| boost.lowered),
            self.held(id).map(|(session, _)| session.playing()),
        );
        if !sessions::outdated(hold.applied.as_ref(), &next) && !force && !dead && !leading {
            return;
        }
        let mut own = self.take_own(id);
        let Some(hold) = self.holds.get(&id) else {
            return;
        };
        let (want, resting) =
            sessions::boost_state(hold.wants_boost(self.can_boost), streams_run, true);
        let replan = match &hold.boost {
            Some(boost) if force && want && !dead => {
                Some(self.boost_plan(id, now).map(|plan| plan != boost.plan))
            }
            _ => None,
        };
        let refused = matches!(replan, Some(Err(_)));
        let moved = matches!(replan, Some(Ok(true)));
        if let Some(Err(error)) = &replan
            && !sessions::settling(error)
        {
            log::warn!("an app plays without its boost or equalizer for now: {error}");
        }
        let mut boosted = hold.boost.is_some() && !dead && !refused && !moved;
        if dead {
            log::warn!("an app's capture ended; it plays without its boost or equalizer for now");
        }
        let starting = want && !boosted && !retry_wait && !dead && !refused;
        if (!want || matches!(replan, Some(Ok(false))))
            && let Some(hold) = self.holds.get_mut(&id)
        {
            hold.unsettled = None;
        }
        if (!want || dead || refused || moved)
            && let Some(hold) = self.holds.get_mut(&id)
        {
            if dead || refused {
                hold.boost_failed(
                    match &replan {
                        Some(Err(error)) => Some(error),
                        _ => None,
                    },
                    now,
                );
            }
            if let Some(boost) = hold.boost.take()
                && !(dead || refused || moved)
            {
                hold.sampling = boost.into_sampling();
            }
            boosted = false;
        }
        if starting {
            self.publish_pids();
            let waiting = Playing {
                gain,
                balance,
                relative,
                boosted: true,
                resting: false,
                own,
            };
            let writes: Vec<Option<Written>> = self
                .held(id)
                .map(|(_, claim)| {
                    let mut write = sessions::session_write(&claim.original, &waiting, false)?;
                    write.volumes.channels.clear();
                    Some(write)
                })
                .collect();
            let changing: Vec<String> = self
                .held(id)
                .zip(&writes)
                .filter(|((session, _), write)| {
                    write
                        .as_ref()
                        .is_some_and(|write| !session.stays(&write.volumes))
                })
                .map(|((_, claim), _)| claim.identifier.clone())
                .collect();
            self.unnote(&changing);
            for ((session, claim), write) in self.held(id).zip(writes) {
                session.boosted.store(true, Ordering::SeqCst);
                if let Some(write) = write {
                    session.write(&claim.original, Some(write), relative, false, false);
                } else {
                    session.observe();
                }
            }
            match self.start_boost(id, now) {
                Ok(boost) => {
                    if let Some(hold) = self.holds.get_mut(&id) {
                        hold.boost = Some(boost);
                        hold.boost_retry_at = None;
                        hold.boost_problem = None;
                        hold.unsettled = None;
                    }
                    boosted = true;
                }
                Err(error) => {
                    if !sessions::settling(&error) {
                        log::warn!("no boost or equalizer for this app: {error}");
                    }
                    if let Some(hold) = self.holds.get_mut(&id) {
                        // After the attempt, which can take seconds.
                        hold.boost_failed(Some(&error), Instant::now());
                    }
                }
            }
        }
        if starting {
            own = self.take_own(id);
        }
        let ready = self
            .holds
            .get(&id)
            .and_then(|hold| Some((hold.boost.as_ref()?, &hold.hush)))
            .is_none_or(|(boost, hush)| {
                boost.lowered
                    || sessions::lowers(
                        boost.level.first(),
                        audio_boost::clock(),
                        audio_boost::ticks(LEAD),
                        boost.started.elapsed(),
                        MOST_LEAD,
                        audio_boost::hushing(hush),
                    )
            });
        let playing = Playing {
            gain,
            balance,
            relative,
            boosted,
            resting,
            own,
        };
        let idle = !self.held(id).any(|(session, _)| session.playing());
        let mut lowering = Lowering::default();
        let mut writes = Vec::new();
        let mut changing = Vec::new();
        for (session, claim) in self.held(id) {
            session.boosted.store(boosted, Ordering::SeqCst);
            let active = session.playing();
            let keeps = sessions::keeps_volume(boosted, ready, active);
            let write = sessions::session_write(&claim.original, &playing, active);
            let volumes = write
                .as_ref()
                .map_or(&claim.original, |write| &write.volumes);
            if !keeps && !session.stays(volumes) {
                changing.push(claim.identifier.clone());
            }
            writes.push((active, keeps, write));
        }
        self.unnote(&changing);
        let mut rewritten = Vec::new();
        for ((session, claim), (active, keeps, write)) in self.held(id).zip(writes) {
            if keeps {
                session.observe();
                continue;
            }
            let target = write.as_ref().map(|write| write.volumes.volume);
            let must_write = self.ledger.must_write(&claim.identifier);
            let written = session.write(&claim.original, write, relative, idle, must_write);
            if must_write {
                rewritten.push((claim.identifier.clone(), written, !session.expired()));
            }
            if boosted && let Some(target) = target {
                let share = playing.share(claim.original.volume);
                lowering.wrote(active, written, share, target, || session.observe());
            }
        }
        for (identifier, wrote, open) in rewritten {
            self.ledger.rewritten(&identifier, wrote, open);
        }
        let before = self.volume_before(id);
        if let Some(hold) = self.holds.get_mut(&id) {
            hold.applied = Some(playing);
            if let Some(boost) = hold.boost.as_ref().filter(|boost| !boost.lowered) {
                boost.level.hold(before);
            }
            if let (Some(boost), Some(quiet)) = (&mut hold.boost, lowering.quiet())
                && !boost.lowered
            {
                let now = audio_boost::clock();
                let (from, gone) = (
                    now + audio_boost::ticks(SETTLE),
                    now + audio_boost::ticks(GONE),
                );
                boost.level.lower(quiet, from, gone);
                boost.lowered = true;
            }
        }
    }

    /// The volume hold `id`'s app has of its own ([`sessions::loudest_own`]), after a change from
    /// outside was kept; its boost plays with it.
    fn take_own(&mut self, id: u64) -> f32 {
        self.rebase(id);
        let own = sessions::loudest_own(self.held(id).map(|(_, claim)| claim.original.volume));
        if let Some(hold) = self.holds.get_mut(&id) {
            hold.own = own;
            if let Some(boost) = &hold.boost {
                boost.level.set_own(own);
            }
        }
        own
    }

    /// Keeps a volume changed from outside on a session of hold `id` as the session's own, where
    /// [`sessions::kept_write`] says so ([`sessions::rebased_original`]), in its claim and in the
    /// list.
    fn rebase(&mut self, id: u64) {
        let mut changed = Vec::new();
        for (instance, claim) in &mut self.claims {
            let Some(session) = self.sessions.get(instance).filter(|_| claim.owner == id) else {
                continue;
            };
            let written = session.written.borrow().clone();
            let (Some(written), Some(observed)) = (written, session.read()) else {
                continue;
            };
            let original = sessions::rebased_original(&claim.original, &written, &observed);
            if original != claim.original {
                changed.push(claim.identifier.clone());
                claim.original = original;
                session.left.borrow_mut().found(observed);
            }
        }
        self.unnote(&changed);
        let mut noted = false;
        for identifier in changed {
            let originals = self
                .claims
                .values()
                .filter(|claim| claim.identifier == identifier)
                .map(|claim| &claim.original);
            noted |= self.ledger.replace(&identifier, originals);
        }
        if noted {
            self.save_ledger();
        }
    }

    /// Where hold `id`'s boost captures and plays at `now`, or why it cannot.
    fn boost_plan(&self, id: u64, now: Instant) -> Result<Plan, TapError> {
        let hold = self.holds.get(&id).ok_or(TapError::ProcessesGone)?;
        let endpoint = sessions::boost_endpoint(
            self.held(id)
                .map(|(session, _)| (session.endpoint.as_str(), session.playing())),
            hold.routed.as_deref().filter(|_| {
                hold.moved_at
                    .is_some_and(|at| now.saturating_duration_since(at) < sessions::MOVE_SETTLE)
            }),
            hold.unsettled
                .map(|since| now.saturating_duration_since(since)),
        )
        .map_err(|step| TapError::Failed { step, status: 0 })?
        .to_owned();
        let playing: Vec<u32> = self.sessions.values().map(|session| session.pid).collect();
        let parents = super::processes::parent_pids();
        let roots = sessions::loopback_roots(
            &hold.pids,
            &playing,
            |pid| parents.get(&pid).copied(),
            std::process::id(),
        )
        .map_err(|step| TapError::Failed { step, status: 0 })?;
        if roots.is_empty() {
            return Err(TapError::ProcessesGone);
        }
        Ok(Plan { roots, endpoint })
    }

    /// Starts the playback of hold `id`'s process trees, whose sessions are not lowered yet, on
    /// its running captures for the spectrum when they capture the same trees, else on new ones.
    fn start_boost(&mut self, id: u64, now: Instant) -> Result<Boost, TapError> {
        let plan = self.boost_plan(id, now)?;
        let hold = self.holds.get_mut(&id).ok_or(TapError::ProcessesGone)?;
        let own = hold.own;
        let hush = hold.hush.clone();
        let links = match hold.sampling.take() {
            Some(sampling)
                if sampling.roots == plan.roots && sampling.links.iter().all(Link::alive) =>
            {
                sampling.links
            }
            _ => plan
                .roots
                .iter()
                .map(|&root| Link::start(root, hold.meter.clone()))
                .collect::<Result<Vec<Link>, TapError>>()?,
        };
        let level = Level::new(self.volume_before(id), own, hush);
        for link in &links {
            link.play(&plan.endpoint, level.clone())?;
        }
        Ok(Boost {
            links,
            plan,
            level,
            started: Instant::now(),
            lowered: false,
        })
    }

    /// Runs or stops hold `id`'s captures for the spectrum while it is not boosted (a boost's
    /// captures keep the samples then).
    fn sample(&mut self, id: u64, now: Instant) {
        let asked = self
            .holds
            .get(&id)
            .is_some_and(|hold| hold.sampling.is_some() || hold.meter.samples_until().is_some());
        if !asked {
            return;
        }
        let streams_run = self.streams_run(id, now);
        let Some(hold) = self.holds.get_mut(&id) else {
            return;
        };
        if hold.boost.is_some() {
            return;
        }
        let ended = hold
            .sampling
            .take_if(|sampling| !sampling.links.iter().all(Link::alive))
            .is_some();
        hold.sampling_failed = sessions::sampling_failure(ended, hold.sampling_failed, now);
        let running = hold.sampling.is_some();
        let listed = self
            .sessions
            .values()
            .any(|session| hold.pids.contains(&session.pid));
        let wanted = sessions::sample_capture(
            running,
            hold.meter.samples_until(),
            now,
            self.can_boost && listed && streams_run,
            hold.sampling_failed,
        );
        if running == wanted {
            return;
        }
        let started = wanted.then(|| self.start_sampling(id));
        let Some(hold) = self.holds.get_mut(&id) else {
            return;
        };
        hold.sampling = None;
        let Some(started) = started else {
            return;
        };
        let failure = started.as_ref().err();
        if let Some(line) = sessions::sampling_failure_line(&mut hold.sampling_logged, failure) {
            log::warn!("{line}");
        }
        hold.sampling_failed = failure.map(|_| Instant::now());
        hold.sampling = started.ok();
    }

    /// Starts captures of hold `id`'s process trees that only keep the spectrum's samples. Any
    /// other process in the trees is captured too; Toolcrab's own tree never is.
    fn start_sampling(&self, id: u64) -> Result<Sampling, TapError> {
        let hold = self.holds.get(&id).ok_or(TapError::ProcessesGone)?;
        let parents = super::processes::parent_pids();
        let roots = sessions::loopback_roots(
            &hold.pids,
            &[],
            |pid| parents.get(&pid).copied(),
            std::process::id(),
        )
        .map_err(|step| TapError::Failed { step, status: 0 })?;
        let links = roots
            .iter()
            .map(|&root| Link::start(root, hold.meter.clone()))
            .collect::<Result<Vec<Link>, TapError>>()?;
        Ok(Sampling { roots, links })
    }

    /// Applies the taps' gains and reads every level.
    fn tick(&mut self, now: Instant) {
        self.publish_pids();
        self.note_left(now);
        let ids: Vec<u64> = self.holds.keys().copied().collect();
        for id in ids {
            self.judge_route(id, now);
            self.apply(id, now, false);
            self.sample(id, now);
            let Some(hold) = self.holds.get(&id) else {
                continue;
            };
            hold.meter.set_boost_problem(sessions::shown_boost_problem(
                hold.wants_boost(self.can_boost),
                hold.last_played.may_run(now),
                hold.boost.is_some(),
                hold.boost_problem,
            ));
            if hold.boost.is_some() {
                continue;
            }
            let mut peak_in = 0.0f32;
            let mut peak_out = 0.0f32;
            for (instance, session) in self
                .sessions
                .iter()
                .filter(|(_, session)| hold.pids.contains(&session.pid))
            {
                let Some(peak) = session.peak() else {
                    continue;
                };
                let (own, heard) = if hold.volume {
                    let claimed = self.claims.get(instance).map(|claim| &claim.original);
                    let level = hold.meter.level();
                    sessions::direct_peaks(peak, level, claimed, hold.own, METER_AFTER_VOLUME)
                } else {
                    sessions::meter_peaks(peak, 1.0, METER_AFTER_VOLUME)
                };
                peak_in = peak_in.max(own);
                peak_out = peak_out.max(heard);
            }
            hold.meter.record(peak_in, peak_out, now);
        }
        for (meter, level) in self.levels.values() {
            let peak = match level {
                // SAFETY: a live meter.
                DeviceLevel::Output(device) => unsafe { device.GetPeakValue() }.unwrap_or(0.0),
                DeviceLevel::Input(capture) => capture.drain(),
            };
            meter.record(peak, peak, now);
        }
    }

    /// Starts a volume tap (`volume`), which plays `equalizer`, or a passive meter on `pids`; a
    /// tap whose `output` is not the default output sends its apps there. A volume tap plays at
    /// `level` from its first pass on. The apps that were hushed play again when it returns, except
    /// after a failed read of the sessions: they stay silent until their volumes, which are not
    /// known then, were applied again.
    ///
    /// Decision record: `docs/adr/0024-windows-audio-read-before-write.md`.
    /// Decision record: `docs/adr/0023-windows-audio-hush.md`.
    fn start_hold(
        &mut self,
        pids: &[crate::Pid],
        level: TapGain,
        equalizer: EqCurve,
        volume: bool,
        output: Option<&str>,
    ) -> Result<(u64, Arc<TapMeter>), TapError> {
        self.take_hush();
        self.read_sessions().map_err(|error| TapError::Failed {
            step: "read the app's sessions",
            status: error
                .downcast_ref::<::windows::core::Error>()
                .map_or(0, |error| error.code().0),
        })?;
        let pids: Vec<u32> = pids.iter().map(|pid| pid.0).collect();
        if !self
            .sessions
            .values()
            .any(|session| pids.contains(&session.pid))
        {
            self.catch_up();
            return Err(TapError::ProcessesGone);
        }
        self.next_id += 1;
        let id = self.next_id;
        let meter = Arc::new(TapMeter::at(level));
        meter.set_equalizer(equalizer);
        let hush = Hush::new(
            &pids,
            &self.catching_up,
            self.holds.values().map(|hold| &*hold.hush),
        );
        self.holds
            .insert(id, Hold::new(pids, hush, meter.clone(), volume));
        self.publish_pids();
        if volume {
            match output.filter(|output| self.sends_away(output)) {
                Some(output) if self.route(id, output) => {
                    let _ = self.read_sessions();
                }
                Some(_) => {}
                None => self.give_back_played_here(id),
            }
        }
        if self.catching_up.is_empty() {
            self.claim(id);
            self.apply(id, Instant::now(), true);
        }
        self.catch_up();
        Ok((id, meter))
    }

    /// Ends tap, meter or level `id`; a tap's sessions that no newer tap holds get back what they
    /// had or were set to from outside, as do those of its apps that no tap took yet, and its
    /// routes are released ([`State::release_routes`]).
    ///
    /// Decision record: `docs/adr/0024-windows-audio-read-before-write.md`.
    /// Decision record: `docs/adr/0022-windows-audio-boost-order.md`.
    fn end(&mut self, id: u64) {
        self.levels.remove(&id);
        self.rebase(id);
        let Some(hold) = self.holds.remove(&id) else {
            return;
        };
        drop(hold);
        self.publish_pids();
        if self.claims.values().any(|claim| claim.owner == id) {
            let _ = self.read_sessions();
        }
        let mine: Vec<String> = self
            .claims
            .iter()
            .filter(|(_, claim)| claim.owner == id)
            .map(|(instance, _)| instance.clone())
            .collect();
        let mut ended = Vec::new();
        for instance in mine {
            let Some(claim) = self.claims.get(&instance) else {
                continue;
            };
            let must_write = self.ledger.must_write(&claim.identifier);
            let restored = self.sessions.get(&instance).map(|session| {
                session.boosted.store(false, Ordering::SeqCst);
                session.restore(&claim.original, must_write)
            });
            ended.push(self.ledger.given_back(&claim.identifier, restored));
            if restored.is_none_or(|restored| !restored.open) {
                // Counted here: the look below must not count it after a sibling made up for it.
                self.claims.remove(&instance);
            }
        }
        if !ended.is_empty() {
            let _ = self.read_sessions();
        }
        let (given, awaited) = self.give_back_never_held(&ended);
        ended.extend(given);
        self.claims.retain(|_, claim| claim.owner != id);
        self.release_routes(id, false);
        self.forget_ended(&ended, &awaited);
    }

    /// Gives the open sessions no tap holds or takes next of the apps in `ended` what they had
    /// ([`sessions::never_held`]). Returns their items and the identifiers of those a tap takes
    /// next, both for [`State::forget_ended`].
    fn give_back_never_held(
        &mut self,
        ended: &[(String, bool)],
    ) -> (Vec<(String, bool)>, BTreeSet<String>) {
        let open = self.sessions.iter().map(|(instance, session)| {
            (instance.as_str(), session.identifier.as_str(), session.pid)
        });
        let held = |instance: &str| self.claims.contains_key(instance);
        let tapped = |pid: u32| self.tapped_pids.contains(&pid);
        let (never_held, awaited) = sessions::never_held(open, ended, held, tapped);
        let mut given = Vec::new();
        for (instance, identifier) in never_held {
            let Some(session) = self.sessions.get(&instance) else {
                continue;
            };
            let found = session.read();
            let Some(volumes) = self.ledger.give_back(&identifier, found.as_ref()) else {
                continue;
            };
            let restored = session.restore(&volumes, self.ledger.must_write(&identifier));
            given.push(self.ledger.given_back(&identifier, Some(restored)));
        }
        (given, awaited)
    }

    /// Whether a tap holds a session with `identifier`.
    fn holds_app(&self, identifier: &str) -> bool {
        self.claims
            .values()
            .any(|claim| claim.identifier == identifier)
    }

    /// Forgets the entries `ended` sessions no longer need ([`Ledger::forget_ended`]), but for the
    /// `awaited` identifiers ([`State::give_back_never_held`]).
    fn forget_ended(&mut self, ended: &[(String, bool)], awaited: &BTreeSet<String>) {
        let claims = &self.claims;
        let held =
            |id: &str| awaited.contains(id) || claims.values().any(|claim| claim.identifier == id);
        if self.ledger.forget_ended(ended, held) {
            self.save_ledger();
        }
    }

    /// Whether a tap towards `output` sends its apps there: the per-app device choice is
    /// offered and `output` is not the default output (where they play anyway).
    fn sends_away(&self, output: &str) -> bool {
        let default = self
            .default_device(AudioSide::Output)
            .ok()
            .as_ref()
            .and_then(device_id);
        crate::capabilities().offers(Some(Capability::AppOutput))
            && !default.is_some_and(|default| default.eq_ignore_ascii_case(output))
    }

    /// Sends hold `id`'s apps to `output`, noting the device each had first; true when one was
    /// moved (it was not there already). An app the system refuses stays where it plays, with one
    /// line in the log. When the answers point at the interface itself ([`model::route_outcome`]),
    /// the per-app device choice is withdrawn for the run; the tap goes on where the apps play.
    ///
    /// Decision record: `docs/adr/0024-windows-audio-read-before-write.md`.
    fn route(&mut self, id: u64, output: &str) -> bool {
        let Some(hold) = self.holds.get(&id) else {
            return false;
        };
        let policy = match AppPolicy::open() {
            Ok(policy) => policy,
            Err(check) => {
                withdraw_app_output(&format!("{check:?}"));
                return false;
            }
        };
        let mut apps: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        for &pid in &hold.pids {
            if let Some(exe) = super::apps::exe_path(pid) {
                apps.entry(sessions::route_key(&exe)).or_default().push(pid);
            }
        }
        let path = model::render_endpoint_path(output);
        let (mut moved, mut routed) = (false, false);
        for (exe, pids) in apps {
            let mut noted = false;
            let answers: Vec<model::RouteAnswer> = if self.ledger.route(&exe).is_some() {
                pids.iter().map(|&pid| policy.route(pid, &path)).collect()
            } else {
                let reads: Vec<Result<AppDevice, i32>> =
                    pids.iter().map(|&pid| policy.get(pid)).collect();
                match reads.iter().find_map(|read| read.as_ref().ok()) {
                    Some(had) => {
                        noted = self.ledger.note_route(&exe, had.clone());
                        if noted {
                            self.save_ledger();
                        }
                        pids.iter().map(|&pid| policy.route(pid, &path)).collect()
                    }
                    None => pids
                        .iter()
                        .zip(reads)
                        .map(|(&pid, read)| model::RouteAnswer {
                            set: Vec::new(),
                            read: read.map(Vec::from),
                            gone: super::apps::exe_path(pid).is_none(),
                        })
                        .collect(),
                }
            };
            let outcome = model::route_outcome(&answers, &path);
            if outcome == RouteOutcome::Refused {
                if noted && !self.routes.contains_key(&exe) && self.ledger.remove_route(&exe) {
                    self.save_ledger();
                }
                log::warn!(
                    "an app stays on its own device, as the system refused to send it \
                     elsewhere ({answers:?})"
                );
                continue;
            }
            let claim = self.routes.entry(exe).or_default();
            claim.owners.insert(id);
            claim.pids.extend(&pids);
            claim.give_back_at = None;
            if outcome == RouteOutcome::Broken {
                self.release_routes(id, true);
                withdraw_app_output(&format!("{answers:?}"));
                return false;
            }
            routed |= outcome == RouteOutcome::Worked;
            moved |= answers
                .iter()
                .any(|answer| !answer.gone && !answer.set.is_empty());
        }
        if let Some(hold) = self.holds.get_mut(&id) {
            hold.routed = routed.then(|| output.to_owned());
            if moved {
                let now = Instant::now();
                hold.unsettled = Some(now);
                hold.moved_at = routed.then_some(now);
            }
        }
        moved
    }

    /// Names on hold `id`'s meter the device its apps play on while none plays on the one it sent
    /// them to ([`sessions::kept_device`]), and pushes the snapshot when that changes. The route
    /// stays.
    ///
    /// Decision record: `docs/adr/0024-windows-audio-read-before-write.md`.
    fn judge_route(&mut self, id: u64, now: Instant) {
        let judge = |state: &Self| {
            let hold = state.holds.get(&id)?;
            let (routed, moved_at) = (hold.routed.as_deref()?, hold.moved_at?);
            let shown = hold.meter.kept_device();
            let sessions: Vec<(&str, bool)> = state
                .held(id)
                .map(|(session, _)| (session.endpoint.as_str(), session.playing()))
                .collect();
            let kept = sessions::kept_device(
                sessions,
                routed,
                now.saturating_duration_since(moved_at),
                shown.as_deref(),
            )
            .map(str::to_owned);
            (kept != shown).then_some(kept)
        };
        let Some(mut kept) = judge(self) else {
            return;
        };
        if kept.is_some() {
            self.refresh();
            match judge(self) {
                Some(fresh) => kept = fresh,
                None => return,
            }
        }
        if let Some(hold) = self.holds.get(&id) {
            hold.meter.set_kept_device(kept);
        }
        self.last = None;
        self.refresh();
    }

    /// Takes tap `id` off the routes it holds. A route no tap holds any more is given back now
    /// (`at_once`) or when [`sessions::route_give_back_at`] says, unless a new tap routes the app
    /// first; an app whose processes all ended stays listed, for when it plays again.
    fn release_routes(&mut self, id: u64, at_once: bool) {
        let now = Instant::now();
        let taps_left = self.holds.values().any(|hold| hold.volume);
        let mut released = Vec::new();
        for (exe, route) in &mut self.routes {
            if route.owners.remove(&id) && route.owners.is_empty() {
                released.push(exe.clone());
            }
        }
        for exe in released {
            let unrouted_tap = self.routes.get(&exe).is_some_and(|route| {
                self.holds
                    .values()
                    .any(|hold| hold.volume && hold.pids.iter().any(|pid| route.pids.contains(pid)))
            });
            if let Some(route) = self.routes.get_mut(&exe) {
                route.give_back_at = Some(if at_once {
                    now
                } else {
                    sessions::route_give_back_at(now, unrouted_tap, taps_left)
                });
            }
        }
        self.give_back_due_routes(now);
    }

    /// Gives back at once the routes no tap holds of the apps volume tap `id` plays where they
    /// are (their device was set back to the default).
    fn give_back_played_here(&mut self, id: u64) {
        let Some(hold) = self.holds.get(&id) else {
            return;
        };
        let now = Instant::now();
        for route in self.routes.values_mut() {
            if route.give_back_at.is_some() && hold.pids.iter().any(|pid| route.pids.contains(pid))
            {
                route.give_back_at = Some(now);
            }
        }
        self.give_back_due_routes(now);
    }

    /// Gives every route no tap holds whose time has come ([`RouteClaim::give_back_at`]) the device
    /// its app had, for the processes still running.
    fn give_back_due_routes(&mut self, now: Instant) {
        let due: Vec<String> = self
            .routes
            .iter()
            .filter(|(_, route)| route.give_back_at.is_some_and(|at| at <= now))
            .map(|(exe, _)| exe.clone())
            .collect();
        if due.is_empty() {
            return;
        }
        let policy = AppPolicy::open().ok();
        let mut changed = false;
        for exe in due {
            let Some(route) = self.routes.remove(&exe) else {
                continue;
            };
            if let (Some(policy), Some(had)) = (&policy, self.ledger.route(&exe).cloned())
                && gave_back(policy, route.pids, &had)
            {
                changed |= self.ledger.remove_route(&exe);
            }
        }
        if changed {
            self.save_ledger();
        }
    }

    fn start_level(&mut self, side: AudioSide) -> Result<(u64, Arc<TapMeter>), TapError> {
        let device = level_device(side, self.default_endpoint(side))?;
        let level = match side {
            // SAFETY: plain values.
            AudioSide::Output => DeviceLevel::Output(
                unsafe { device.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None) }
                    .map_err(failed("read the output level"))?,
            ),
            AudioSide::Input => DeviceLevel::Input(InputCapture::start(&device)?),
        };
        self.next_id += 1;
        let meter = Arc::new(TapMeter::new(1.0));
        meter.set_sample_rate(audio_boost::RATE as f32);
        self.levels.insert(self.next_id, (meter.clone(), level));
        Ok((self.next_id, meter))
    }

    /// Makes `uid` the default device of `side`. A switch that fails for this device is an error;
    /// when the answers point at the interface itself ([`model::choice_verdict`]), both device
    /// choices are withdrawn for the run, and the error says so once.
    fn set_default(&self, side: AudioSide, uid: &str) -> Result<()> {
        let choice = match side {
            AudioSide::Output => Capability::OutputChoice,
            AudioSide::Input => Capability::InputChoice,
        };
        if !crate::capabilities().offers(Some(choice)) {
            return Err(Unsupported("choosing the default sound device").into());
        }
        let is_active = || {
            self.active(flow(side)).is_ok_and(|devices| {
                devices
                    .iter()
                    .any(|device| device_id(device).is_some_and(|id| id.eq_ignore_ascii_case(uid)))
            })
        };
        ensure!(
            is_active(),
            "there is no audio {} device {uid}",
            side_word(side)
        );
        let results = match set_default_endpoint(uid) {
            Ok(results) => results,
            Err(check) => return Err(withdraw_choice(&format!("{check:?}"))),
        };
        let deadline = Instant::now() + CHOICE_SHOWS_WITHIN;
        loop {
            let now_default = self.default_ids(side);
            let waited_out = Instant::now() >= deadline;
            let still_active = waited_out && is_active();
            let detail = || {
                let calls: Vec<String> = results
                    .iter()
                    .map(|result| format!("{:#010x}", *result as u32))
                    .collect();
                format!(
                    "calls {} and the default is {:?}",
                    calls.join(" "),
                    now_default.first().cloned().flatten()
                )
            };
            match model::choice_verdict(&results, uid, &now_default, waited_out, still_active) {
                ChoiceVerdict::Worked => return Ok(()),
                ChoiceVerdict::Wait => thread::sleep(Duration::from_millis(20)),
                ChoiceVerdict::Failed => bail!(
                    "the {} device did not switch ({})",
                    side_word(side),
                    detail()
                ),
                ChoiceVerdict::Broken => return Err(withdraw_choice(&detail())),
            }
        }
    }

    /// The id of the default device of `side` for each role.
    fn default_ids(&self, side: AudioSide) -> Vec<Option<String>> {
        ROLES
            .iter()
            // SAFETY: plain values.
            .map(|role| unsafe { self.enumerator.GetDefaultAudioEndpoint(flow(side), *role) })
            .map(|device| device.ok().as_ref().and_then(device_id))
            .collect()
    }

    fn set_mute(&self, side: AudioSide, muted: bool) -> Result<()> {
        let volume = self.default_volume(side, DeviceControl::Mute)?;
        // SAFETY: a live endpoint volume; no event context.
        unsafe { volume.SetMute(muted, std::ptr::null()) }
            .with_context(|| format!("could not change the {} mute", side_word(side)))
    }

    fn set_volume(&self, side: AudioSide, level: f32) -> Result<()> {
        let volume = self.default_volume(side, DeviceControl::Volume)?;
        // SAFETY: a live endpoint volume; no event context.
        unsafe { volume.SetMasterVolumeLevelScalar(crate::clamp_volume(level), std::ptr::null()) }
            .with_context(|| format!("could not change the {} volume", side_word(side)))
    }

    fn balance(&self) -> Result<Option<f32>> {
        let side = AudioSide::Output;
        let Some(device) = found_device(side, self.default_endpoint(side))? else {
            return Ok(None);
        };
        let Some(volume) = control_in(DeviceControl::Balance, endpoint_volume(&device))? else {
            return Ok(None);
        };
        Ok(model::balance(&channels_of(&volume)?))
    }

    fn set_balance(&self, balance: f32) -> Result<()> {
        let (side, control) = (AudioSide::Output, DeviceControl::Balance);
        let volume = self.default_volume(side, control)?;
        let channels = channels_of(&volume)?;
        let levels = control.there(side, Ok(model::with_balance(&channels, balance)))?;
        for (channel, (level, now)) in levels.into_iter().zip(channels).enumerate() {
            if level != now {
                // SAFETY: a live endpoint volume; the channel is below its count.
                unsafe {
                    volume.SetChannelVolumeLevelScalar(channel as u32, level, std::ptr::null())
                }
                .context("could not change the balance")?;
            }
        }
        Ok(())
    }
}

/// One more copy of a snapshot result (an error keeps its text).
fn copy(update: &Result<AudioSnapshot>) -> Result<AudioSnapshot> {
    match update {
        Ok(snapshot) => Ok(snapshot.clone()),
        Err(error) => Err(anyhow!("{error:#}")),
    }
}

/// Withdraws both device choices for the run; the error that says why (`detail`) and that the
/// pickers are hidden.
fn withdraw_choice(detail: &str) -> anyhow::Error {
    crate::capabilities::withdraw(Capability::OutputChoice);
    crate::capabilities::withdraw(Capability::InputChoice);
    anyhow!(
        "choosing the default sound device does not work on this system ({detail}); the device \
         pickers are hidden until Toolcrab restarts"
    )
}

/// Withdraws the per-app device choice for the run and says why (`detail`), once.
fn withdraw_app_output(detail: &str) {
    crate::capabilities::withdraw(Capability::AppOutput);
    log::warn!(
        "playing an app on another sound device does not work on this system \
         ({detail}); the app device buttons are hidden until Toolcrab restarts"
    );
}

/// Gives the device an app `had` back to each of its `pids` still running; true when one took it.
fn gave_back(policy: &AppPolicy, pids: impl IntoIterator<Item = u32>, had: &AppDevice) -> bool {
    pids.into_iter()
        .filter(|&pid| policy.set(pid, had).iter().all(|result| *result >= 0))
        .count()
        > 0
}

fn flow(side: AudioSide) -> EDataFlow {
    match side {
        AudioSide::Output => eRender,
        AudioSide::Input => eCapture,
    }
}

fn side_word(side: AudioSide) -> &'static str {
    match side {
        AudioSide::Output => "output",
        AudioSide::Input => "input",
    }
}

/// The default device of `side` from what the system `found`; `None` when it answered that there
/// is none.
fn found_device<T>(
    side: AudioSide,
    found: ::windows::core::Result<T>,
) -> Result<Option<T>, TapError> {
    none_if_absent(found).map_err(failed(find_step(side)))
}

/// The default device of `side` that was `found`, by the unique id that `id_of` reads (`None`: a
/// text that cannot be read).
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
fn named<T>(
    side: AudioSide,
    found: Result<Option<T>, TapError>,
    id_of: impl FnOnce(T) -> ::windows::core::Result<Option<String>>,
) -> DefaultDevice {
    let step = find_step(side);
    let id = |device| {
        id_of(device)
            .map_err(failed(step))?
            .ok_or(TapError::Failed { step, status: 0 })
    };
    found.and_then(|device| device.map(id).transpose()).into()
}

/// The default device of `side` to read the level of, from what the system `found`.
fn level_device<T>(side: AudioSide, found: ::windows::core::Result<T>) -> Result<T, TapError> {
    match side {
        AudioSide::Output => {
            output_there(none_if_absent(found).map_err(failed("read the output level")))
        }
        AudioSide::Input => found.map_err(failed("find a microphone")),
    }
}

/// `None` when the system answered that there is no such device; any other error stays.
pub(super) fn none_if_absent<T>(
    found: ::windows::core::Result<T>,
) -> ::windows::core::Result<Option<T>> {
    match found {
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
        found => found.map(Some),
    }
}

/// A `step` that failed with a system error, with its code.
fn failed(step: &'static str) -> impl Fn(::windows::core::Error) -> TapError {
    move |error| TapError::Failed {
        step,
        status: error.code().0,
    }
}

/// Why a `step` of the microphone's capture failed: no permission when Windows denied access,
/// else [`failed`].
fn no_capture(step: &'static str) -> impl Fn(::windows::core::Error) -> TapError {
    move |error| match error.code() {
        E_ACCESSDENIED => TapError::NoMicrophoneAccess,
        _ => failed(step)(error),
    }
}

/// `control` of a device from the interface that holds it, as Windows `answered`; `None` when the
/// device does not support that interface.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
fn control_in<T>(
    control: DeviceControl,
    answered: ::windows::core::Result<T>,
) -> Result<Option<T>, TapError> {
    let answered = answered.map(Some).map_err(|error| error.code().0);
    control.found(E_NOINTERFACE.0, answered)
}

fn endpoint_volume(device: &IMMDevice) -> ::windows::core::Result<IAudioEndpointVolume> {
    // SAFETY: plain values.
    unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }
}

/// The volume of each channel of `volume`.
fn channels_of(volume: &IAudioEndpointVolume) -> Result<Vec<f32>> {
    // SAFETY: a live endpoint volume; each channel is below its count.
    let count = unsafe { volume.GetChannelCount() }?;
    (0..count)
        .map(|channel| unsafe { volume.GetChannelVolumeLevelScalar(channel) })
        .collect::<::windows::core::Result<Vec<f32>>>()
        .context("the channel volumes cannot be read")
}

fn mute_of(volume: &IAudioEndpointVolume) -> ::windows::core::Result<bool> {
    // SAFETY: a live endpoint volume.
    unsafe { volume.GetMute() }.map(|muted| muted.as_bool())
}

/// The state a snapshot gives `control`, `read` from the interface that holds it, as Windows
/// `answered` for it; absent when it was not asked for (`None`).
fn control_state<V, T>(
    control: DeviceControl,
    answered: Option<&::windows::core::Result<V>>,
    read: impl FnOnce(&V) -> ::windows::core::Result<T>,
) -> ControlState<T> {
    answered.map_or(ControlState::Absent, |answered| {
        let value = answered.as_ref().map_err(Clone::clone).and_then(read);
        control_in(control, value).into()
    })
}

fn device_id(device: &IMMDevice) -> Option<String> {
    // SAFETY: a live device; the string it returns is taken (and freed) at once.
    take(unsafe { device.GetId() }.ok()?)
}

/// The text of a string the COM allocator gave; it is freed.
pub(super) fn take(text: PWSTR) -> Option<String> {
    // SAFETY: a NUL-terminated string from the COM allocator, read once and then freed once.
    unsafe {
        let read = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as *const c_void));
        read
    }
}

/// Property `key` of `store`, read by `read`; `None` when it is missing or of another type.
fn property<T>(
    store: &IPropertyStore,
    key: &PROPERTYKEY,
    read: fn(&PROPVARIANT) -> Option<T>,
) -> Option<T> {
    // SAFETY: the key outlives the call.
    let mut value = unsafe { store.GetValue(key) }.ok()?;
    let read = read(&value);
    // SAFETY: the value is this call's and cleared once.
    let _ = unsafe { PropVariantClear(&mut value) };
    read
}

fn text_of(value: &PROPVARIANT) -> Option<String> {
    // SAFETY: a live value; the string it returns is taken (and freed) at once.
    take(unsafe { PropVariantToStringAlloc(value) }.ok()?)
}

fn number_of(value: &PROPVARIANT) -> Option<u32> {
    // SAFETY: a live value.
    unsafe { PropVariantToUInt32(value) }.ok()
}

/// The exe name of process `pid`, for a fallback label.
fn process_name(pid: u32) -> Option<String> {
    let path = super::apps::exe_path(pid)?;
    std::path::Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

/// The registered device notifications, and the volume callbacks of the default output and
/// input; dropping it unregisters them.
struct Listening {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
    volumes: [Option<Followed>; 2],
}

impl Listening {
    fn start(enumerator: &IMMDeviceEnumerator, events: &mpsc::Sender<Message>) -> Option<Self> {
        let client: IMMNotificationClient = DeviceEvents(events.clone()).into();
        // SAFETY: a live enumerator and callback object.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.ok()?;
        Some(Self {
            enumerator: enumerator.clone(),
            client,
            volumes: [None, None],
        })
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.volumes = [None, None];
        // SAFETY: unregisters the callback `start` registered.
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}

/// A volume callback registered on one endpoint.
struct Followed {
    id: String,
    volume: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}

impl Followed {
    fn start(
        enumerator: &IMMDeviceEnumerator,
        id: &str,
        events: &mpsc::Sender<Message>,
    ) -> Option<Self> {
        // SAFETY: the id is NUL-terminated and outlives the call.
        let device = unsafe { enumerator.GetDevice(&HSTRING::from(id)) }.ok()?;
        let volume = endpoint_volume(&device).ok()?;
        let callback: IAudioEndpointVolumeCallback = VolumeEvents(events.clone()).into();
        // SAFETY: a live endpoint volume and callback object.
        unsafe { volume.RegisterControlChangeNotify(&callback) }.ok()?;
        Some(Self {
            id: id.to_owned(),
            volume,
            callback,
        })
    }
}

impl Drop for Followed {
    fn drop(&mut self) {
        // SAFETY: unregisters the callback `start` registered.
        let _ = unsafe { self.volume.UnregisterControlChangeNotify(&self.callback) };
    }
}

/// Endpoint notifications: they only wake the worker, never call back into COM.
#[::windows::core::implement(IMMNotificationClient)]
struct DeviceEvents(mpsc::Sender<Message>);

impl DeviceEvents_Impl {
    fn changed(&self) -> ::windows::core::Result<()> {
        let _ = self.0.send(Message::Changed);
        Ok(())
    }
}

impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> ::windows::core::Result<()> {
        self.changed()
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> ::windows::core::Result<()> {
        self.changed()
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> ::windows::core::Result<()> {
        self.changed()
    }

    fn OnDefaultDeviceChanged(
        &self,
        _: EDataFlow,
        _: ERole,
        _: &PCWSTR,
    ) -> ::windows::core::Result<()> {
        self.changed()
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> ::windows::core::Result<()> {
        self.changed()
    }
}

/// Volume and mute changes of one endpoint: they only wake the worker.
#[::windows::core::implement(IAudioEndpointVolumeCallback)]
struct VolumeEvents(mpsc::Sender<Message>);

impl IAudioEndpointVolumeCallback_Impl for VolumeEvents_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> ::windows::core::Result<()> {
        let _ = self.0.send(Message::Changed);
        Ok(())
    }
}

/// A new session on an endpoint: a boosted app's hushes that app's copy (it plays at its own
/// volume until the worker lowers it); a tapped app's has the worker read the sessions at once,
/// and while a boost runs any but Toolcrab's own (a copy) does; it wakes the worker.
#[::windows::core::implement(IAudioSessionNotification)]
struct NewSessions(mpsc::Sender<Message>);

impl IAudioSessionNotification_Impl for NewSessions_Impl {
    fn OnSessionCreated(&self, session: Ref<IAudioSessionControl>) -> ::windows::core::Result<()> {
        let pid = session
            .as_ref()
            .and_then(|session| session.cast::<IAudioSessionControl2>().ok())
            // SAFETY: a live session control, for the duration of the call.
            .and_then(|session| unsafe { session.GetProcessId() }.ok());
        let own = std::process::id();
        if sessions::new_session_of(pid, own, audio_boost::is_boosted) {
            audio_boost::hush(pid);
        }
        if sessions::new_session_of(pid, own, |pid| TAPPED.contains(pid)) {
            NEW_TAPPED.store(true, Ordering::SeqCst);
        }
        if pid != Some(own) {
            PROMPT.store(true, Ordering::SeqCst);
        }
        let _ = self.0.send(Message::Changed);
        Ok(())
    }
}

/// Whether a volume change came from Toolcrab itself.
fn ours(context: *const GUID) -> bool {
    // SAFETY: the system passes null or a live GUID for the duration of the call.
    !context.is_null() && unsafe { *context } == OUR_CHANGE
}

/// One session's changes (state, volume from elsewhere, end): they wake the worker. On a
/// session a boost holds, a volume from elsewhere or the start of playing also hushes its
/// app's copy, and a change of state has the worker read the sessions at once.
///
/// Decision record: `docs/adr/0023-windows-audio-hush.md`.
#[::windows::core::implement(IAudioSessionEvents)]
struct SessionEvents {
    events: mpsc::Sender<Message>,
    pid: u32,
    boosted: Arc<AtomicBool>,
}

impl SessionEvents_Impl {
    fn changed(&self) -> ::windows::core::Result<()> {
        let _ = self.events.send(Message::Changed);
        Ok(())
    }

    fn volume_changed(&self, context: *const GUID) -> ::windows::core::Result<()> {
        if ours(context) {
            return Ok(());
        }
        if self.boosted.load(Ordering::SeqCst) {
            audio_boost::hush(Some(self.pid));
        }
        self.changed()
    }
}

impl IAudioSessionEvents_Impl for SessionEvents_Impl {
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> ::windows::core::Result<()> {
        Ok(())
    }

    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> ::windows::core::Result<()> {
        Ok(())
    }

    fn OnSimpleVolumeChanged(
        &self,
        _: f32,
        _: BOOL,
        context: *const GUID,
    ) -> ::windows::core::Result<()> {
        self.volume_changed(context)
    }

    fn OnChannelVolumeChanged(
        &self,
        _: u32,
        _: *const f32,
        _: u32,
        context: *const GUID,
    ) -> ::windows::core::Result<()> {
        self.volume_changed(context)
    }

    fn OnGroupingParamChanged(
        &self,
        _: *const GUID,
        _: *const GUID,
    ) -> ::windows::core::Result<()> {
        Ok(())
    }

    fn OnStateChanged(&self, state: AudioSessionState) -> ::windows::core::Result<()> {
        let boosted = self.boosted.load(Ordering::SeqCst);
        if sessions::state_hushes(boosted, state.0) {
            audio_boost::hush(Some(self.pid));
        }
        if boosted {
            PROMPT.store(true, Ordering::SeqCst);
        }
        self.changed()
    }

    fn OnSessionDisconnected(
        &self,
        _: AudioSessionDisconnectReason,
    ) -> ::windows::core::Result<()> {
        self.changed()
    }
}

struct WindowsAudioSource;

/// Dropping it ends the watch; no update comes after the drop returns.
struct WindowsAudioWatch(u64);

impl AudioWatch for WindowsAudioWatch {}

impl Drop for WindowsAudioWatch {
    fn drop(&mut self) {
        let id = self.0;
        let _ = ask(move |state| {
            state.unwatch(id);
            Ok(())
        });
    }
}

/// A volume tap, a passive meter or a device level; dropping it ends it, and a tap's sessions
/// have their volumes back when the drop returns.
struct WindowsTap {
    id: u64,
    meter: Arc<TapMeter>,
}

impl VolumeTap for WindowsTap {
    fn meter(&self) -> Arc<TapMeter> {
        self.meter.clone()
    }
}

impl Drop for WindowsTap {
    fn drop(&mut self) {
        let id = self.id;
        let _ = ask(move |state| {
            state.end(id);
            Ok(())
        });
    }
}

fn tap((id, meter): (u64, Arc<TapMeter>)) -> Box<dyn VolumeTap> {
    Box::new(WindowsTap { id, meter })
}

impl AudioSource for WindowsAudioSource {
    fn processes(&self) -> Result<Vec<AudioProcess>> {
        ask(|state| {
            state.read_sessions()?;
            Ok(state.processes())
        })
    }

    fn watch(&self, on_update: OnAudioUpdate) -> Result<Box<dyn AudioWatch>> {
        let id = ask_or_undo(move |state| Ok(state.watch(on_update)), State::unwatch)?;
        Ok(Box::new(WindowsAudioWatch(id)))
    }

    /// An `output` that is not the default output becomes the apps' own device while the tap runs
    /// ([`State::route`]).
    fn start_tap(
        &self,
        pids: &[crate::Pid],
        level: TapGain,
        equalizer: EqCurve,
        output: &str,
    ) -> Result<Box<dyn VolumeTap>, TapError> {
        let pids = pids.to_vec();
        let output = output.to_owned();
        ask_tap(move |state| state.start_hold(&pids, level, equalizer, true, Some(&output)))
            .map(tap)
    }

    fn set_default_output(&self, uid: &str) -> Result<()> {
        let uid = uid.to_owned();
        ask(move |state| state.set_default(AudioSide::Output, &uid))
    }

    fn start_meter(&self, pids: &[crate::Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
        let pids = pids.to_vec();
        let level = TapGain::centred(1.0);
        ask_tap(move |state| state.start_hold(&pids, level, EqCurve::flat(), false, None)).map(tap)
    }

    fn set_output_mute(&self, muted: bool) -> Result<()> {
        ask(move |state| state.set_mute(AudioSide::Output, muted))
    }

    fn set_input_mute(&self, muted: bool) -> Result<()> {
        ask(move |state| state.set_mute(AudioSide::Input, muted))
    }

    fn output_balance(&self) -> Result<Option<f32>> {
        ask(|state| state.balance())
    }

    fn set_output_balance(&self, balance: f32) -> Result<()> {
        let Some(balance) = crate::checked_balance(balance) else {
            bail!("the balance must be a number from 0 to 1");
        };
        ask(move |state| state.set_balance(balance))
    }

    fn set_volume(&self, side: AudioSide, volume: f32) -> Result<()> {
        ensure!(!volume.is_nan(), "the volume must be a number from 0 to 1");
        ask(move |state| state.set_volume(side, volume))
    }

    fn set_default_input(&self, uid: &str) -> Result<()> {
        let uid = uid.to_owned();
        ask(move |state| state.set_default(AudioSide::Input, &uid))
    }

    fn start_level(&self, side: AudioSide) -> Result<Box<dyn VolumeTap>, TapError> {
        ask_tap(move |state| state.start_level(side)).map(tap)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use ::windows::Win32::Foundation::E_FAIL;
    use ::windows::Win32::Media::Audio::{
        IMMDeviceCollection, IMMDeviceCollection_Impl, IMMDeviceEnumerator_Impl,
    };

    use super::*;

    const MUSIC: u32 = 10;
    const CHAT: u32 = 20;
    const GONE_APP: u32 = 30;

    #[::windows::core::implement(IMMDeviceCollection)]
    struct NoEndpoints;

    impl IMMDeviceCollection_Impl for NoEndpoints_Impl {
        fn GetCount(&self) -> ::windows::core::Result<u32> {
            Ok(0)
        }

        fn Item(&self, _: u32) -> ::windows::core::Result<IMMDevice> {
            Err(E_FAIL.into())
        }
    }

    /// An audio system without endpoints, whose list can be read while `readable`.
    #[::windows::core::implement(IMMDeviceEnumerator)]
    struct Silent {
        readable: Arc<AtomicBool>,
    }

    impl IMMDeviceEnumerator_Impl for Silent_Impl {
        fn EnumAudioEndpoints(
            &self,
            _: EDataFlow,
            _: DEVICE_STATE,
        ) -> ::windows::core::Result<IMMDeviceCollection> {
            if self.readable.load(Ordering::SeqCst) {
                Ok(NoEndpoints.into())
            } else {
                Err(E_FAIL.into())
            }
        }

        fn GetDefaultAudioEndpoint(
            &self,
            _: EDataFlow,
            _: ERole,
        ) -> ::windows::core::Result<IMMDevice> {
            Err(E_FAIL.into())
        }

        fn GetDevice(&self, _: &PCWSTR) -> ::windows::core::Result<IMMDevice> {
            Err(E_FAIL.into())
        }

        fn RegisterEndpointNotificationCallback(
            &self,
            _: Ref<IMMNotificationClient>,
        ) -> ::windows::core::Result<()> {
            Err(E_FAIL.into())
        }

        fn UnregisterEndpointNotificationCallback(
            &self,
            _: Ref<IMMNotificationClient>,
        ) -> ::windows::core::Result<()> {
            Err(E_FAIL.into())
        }
    }

    /// A worker that holds one tap on the music app and one on the chat app. The pending hushes are
    /// one static of the process, so only one worker exists at a time.
    struct Worker {
        state: State,
        readable: Arc<AtomicBool>,
        _alone: MutexGuard<'static, ()>,
    }

    impl Worker {
        fn new() -> Self {
            static ALONE: Mutex<()> = Mutex::new(());
            let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
            audio_boost::take_hush([]);
            let readable = Arc::new(AtomicBool::new(true));
            let enumerator = Silent {
                readable: readable.clone(),
            };
            let mut state = State::new(enumerator.into(), mpsc::channel().0, None);
            for pid in [MUSIC, CHAT] {
                let hush = Hush::new(&[pid], &ChangedApps::default(), []);
                let meter = Arc::new(TapMeter::at(TapGain::centred(1.0)));
                let mut hold = Hold::new(vec![pid], hush, meter, true);
                hold.applied = Some(Playing {
                    gain: 1.0,
                    balance: 0.0,
                    relative: false,
                    boosted: false,
                    resting: false,
                    own: 1.0,
                });
                state.holds.insert(u64::from(pid), hold);
            }
            state.next_id = 100;
            Self {
                state,
                readable,
                _alone: alone,
            }
        }

        fn start(&mut self) -> Option<TapError> {
            self.state
                .start_hold(
                    &[crate::Pid(GONE_APP)],
                    TapGain::centred(1.0),
                    EqCurve::flat(),
                    true,
                    None,
                )
                .err()
        }

        /// Whether the copy of `pid` plays the blocks captured once the volumes settled.
        fn plays(&self, pid: u32) -> bool {
            let settled = audio_boost::clock() + audio_boost::ticks(SETTLE);
            !self.state.holds[&u64::from(pid)]
                .hush
                .hushes(&sessions::Changed::new(), settled)
        }

        /// Whether the volumes of `pid`'s tap were applied since the worker started: without
        /// sessions that forgets what was applied before.
        fn applied_again(&self, pid: u32) -> bool {
            self.state.holds[&u64::from(pid)].applied.is_none()
        }
    }

    #[test]
    fn only_a_worker_that_does_not_run_says_there_is_no_audio_thread() {
        const SHORT: Duration = Duration::from_millis(20);
        let told = |settled: bool, answer: &mpsc::Receiver<Result<u32>>| {
            wait_for_answer(answer, &AtomicBool::new(settled), SHORT)
                .map_err(|error| unanswered(&error))
        };
        let late = TapError::Failed {
            step: "reach the audio thread",
            status: 0,
        };

        let (reply, answer) = mpsc::channel();
        assert_eq!(told(false, &answer), Err(late.clone()), "still busy");
        reply.send(Ok(7)).unwrap();
        assert_eq!(told(false, &answer), Ok(7));
        drop(reply);
        for settled in [false, true] {
            assert_eq!(told(settled, &answer), Err(TapError::NoAudioThread));
        }

        let (reply, answer) = mpsc::channel();
        let answers = thread::spawn(move || {
            thread::sleep(SHORT * 5);
            reply.send(Ok(8)).unwrap();
        });
        assert_eq!(told(true, &answer), Ok(8), "the answer is on its way");
        answers.join().unwrap();

        let never_started = NoAnswer::NotRunning("the audio devices cannot be read".into());
        assert_eq!(unanswered(&never_started.into()), TapError::NoAudioThread);
        assert_eq!(unanswered(&anyhow!("another error")), late);
    }

    #[test]
    fn a_mute_without_an_answer_of_the_worker_is_a_failure_not_an_absent_mute() {
        let known = [
            ControlState::Present(true),
            ControlState::Present(false),
            ControlState::Absent,
            ControlState::Failed(DeviceControl::Mute.failed(E_FAIL.0)),
        ];
        for state in known {
            assert_eq!(mute_answered(Ok(state.clone())), state);
        }
        for error in [NoAnswer::Late, NoAnswer::ended()] {
            let error = anyhow::Error::from(error);
            let failed = ControlState::Failed(unanswered(&error));
            assert_eq!(mute_answered(Err(error)), failed);
        }
    }

    #[test]
    fn a_level_has_no_output_device_only_when_windows_answers_with_none() {
        use AudioSide::{Input, Output};
        const NONE: HRESULT = HRESULT(0x8007_0490_u32 as i32);
        const SERVICE_NOT_RUNNING: HRESULT = HRESULT(0x8889_0010_u32 as i32);
        let failed = |step, code: HRESULT| {
            let status = code.0;
            Err(TapError::Failed { step, status })
        };

        for side in [Output, Input] {
            assert_eq!(level_device(side, Ok(7)), Ok(7));
        }
        let answer = |side, code: HRESULT| level_device::<u32>(side, Err(code.into()));
        assert_eq!(answer(Output, NONE), Err(TapError::NoOutputDevice));
        assert_eq!(answer(Input, NONE), failed("find a microphone", NONE));
        for code in [E_FAIL, E_ACCESSDENIED, SERVICE_NOT_RUNNING] {
            let output = failed("read the output level", code);
            assert_eq!(answer(Output, code), output);
            assert_eq!(answer(Input, code), failed("find a microphone", code));
        }
    }

    #[test]
    fn a_change_finds_no_device_only_when_windows_answers_with_none() {
        use AudioSide::{Input, Output};
        const NONE: HRESULT = HRESULT(0x8007_0490_u32 as i32);
        const SERVICE_NOT_RUNNING: HRESULT = HRESULT(0x8889_0010_u32 as i32);
        for (side, word) in [(Output, "output"), (Input, "input")] {
            assert_eq!(device_there(side, found_device(side, Ok(7))).unwrap(), 7);
            assert_eq!(found_device(side, Ok(7)), Ok(Some(7)));
            assert_eq!(found_device::<u32>(side, Err(NONE.into())), Ok(None));
            let told = |code: HRESULT| {
                let found = found_device::<u32>(side, Err(code.into()));
                let error = device_there(side, found).unwrap_err();
                format!("{error:#}")
            };
            assert_eq!(told(NONE), format!("there is no audio {word} device"));
            for code in [E_FAIL, E_ACCESSDENIED, SERVICE_NOT_RUNNING] {
                assert_eq!(
                    told(code),
                    format!(
                        "the audio system could not find the default {word} device (error \
                         0x{:08x})",
                        code.0
                    )
                );
            }
        }
    }

    #[test]
    fn a_control_is_absent_only_when_windows_does_not_support_its_interface() {
        const DEVICE_INVALIDATED: HRESULT = HRESULT(0x8889_0004_u32 as i32);
        const NOT_FOUND: HRESULT = HRESULT(0x8007_0490_u32 as i32);
        for (control, name) in [
            (DeviceControl::Mute, "mute"),
            (DeviceControl::Volume, "volume"),
            (DeviceControl::Balance, "balance"),
        ] {
            assert_eq!(control_in(control, Ok(7)), Ok(Some(7)));
            let unsupported = control_in::<u32>(control, Err(E_NOINTERFACE.into()));
            assert_eq!(unsupported, Ok(None));
            for code in [E_FAIL, E_ACCESSDENIED, DEVICE_INVALIDATED, NOT_FOUND] {
                let found = control_in::<u32>(control, Err(code.into()));
                let told = control.there(AudioSide::Output, found).unwrap_err();
                assert_eq!(
                    told.to_string(),
                    format!(
                        "the audio system could not look up the device's {name} control (error \
                         0x{:08x})",
                        code.0
                    )
                );
            }
        }
    }

    #[test]
    fn a_snapshot_says_no_control_only_when_windows_does_not_support_its_interface() {
        const DEVICE_INVALIDATED: HRESULT = HRESULT(0x8889_0004_u32 as i32);
        for control in [DeviceControl::Mute, DeviceControl::Volume] {
            let read = |value: &u32| Ok(value + 1);
            assert_eq!(
                control_state(control, Some(&Ok(7)), read),
                ControlState::Present(8)
            );
            assert_eq!(
                control_state::<u32, u32>(control, None, read),
                ControlState::Absent,
                "not the default device"
            );
            assert_eq!(
                control_state(control, Some(&Err(E_NOINTERFACE.into())), read),
                ControlState::Absent
            );
            for code in [E_FAIL, E_ACCESSDENIED, DEVICE_INVALIDATED] {
                let failed = ControlState::Failed(control.failed(code.0));
                let no_interface = Err(code.into());
                assert_eq!(control_state(control, Some(&no_interface), read), failed);
                let unread = |_: &u32| -> ::windows::core::Result<u32> { Err(code.into()) };
                assert_eq!(control_state(control, Some(&Ok(7)), unread), failed);
            }
        }
    }

    #[test]
    fn a_snapshot_has_no_default_device_only_when_windows_answers_with_none() {
        use AudioSide::{Input, Output};
        const NONE: HRESULT = HRESULT(0x8007_0490_u32 as i32);
        const SERVICE_NOT_RUNNING: HRESULT = HRESULT(0x8889_0010_u32 as i32);
        for side in [Output, Input] {
            let step = find_step(side);
            let failed = |status| DefaultDevice::Failed(TapError::Failed { step, status });
            let answer = |answered| {
                named(side, found_device::<u32>(side, answered), |_| {
                    Ok(Some("device".into()))
                })
            };
            assert_eq!(answer(Ok(7)), DefaultDevice::Present("device".into()));
            assert_eq!(answer(Err(NONE.into())), DefaultDevice::Missing);
            for code in [E_FAIL, E_ACCESSDENIED, SERVICE_NOT_RUNNING] {
                assert_eq!(answer(Err(code.into())), failed(code.0));
            }
            for code in [E_FAIL, NONE] {
                let nameless = named(side, Ok(Some(7)), |_| Err(code.into()));
                assert_eq!(nameless, failed(code.0), "a device whose id cannot be read");
            }
            assert_eq!(named(side, Ok(Some(7)), |_| Ok(None)), failed(0));
            assert_eq!(Worker::new().state.default_named(side), failed(E_FAIL.0));
        }
    }

    #[test]
    fn mute_volume_and_balance_say_the_systems_error() {
        let worker = Worker::new();
        let state = &worker.state;
        let told = |outcome: Result<()>| format!("{:#}", outcome.unwrap_err());
        let failed = |word: &str| {
            format!("the audio system could not find the default {word} device (error 0x80004005)")
        };
        for (side, word) in [(AudioSide::Output, "output"), (AudioSide::Input, "input")] {
            assert_eq!(told(state.set_mute(side, true)), failed(word));
            assert_eq!(told(state.set_volume(side, 0.5)), failed(word));
        }
        assert_eq!(told(state.set_balance(0.5)), failed("output"));
        assert_eq!(told(state.balance().map(|_| ())), failed("output"));
    }

    #[test]
    fn a_capture_step_says_no_permission_only_when_windows_denies_access() {
        let step = "open the microphone";
        const DEVICE_IN_USE: HRESULT = HRESULT(0x8889_000a_u32 as i32);
        let told = |code: HRESULT| no_capture(step)(code.into());
        assert_eq!(told(E_ACCESSDENIED), TapError::NoMicrophoneAccess);
        for code in [E_FAIL, DEVICE_IN_USE] {
            let status = code.0;
            assert_eq!(told(code), TapError::Failed { step, status });
        }
    }

    #[test]
    fn a_level_that_cannot_read_the_default_device_fails_with_its_error() {
        let mut worker = Worker::new();
        for (side, step) in [
            (AudioSide::Output, "read the output level"),
            (AudioSide::Input, "find a microphone"),
        ] {
            let status = E_FAIL.0;
            let error = worker.state.start_level(side).err();
            assert_eq!(error, Some(TapError::Failed { step, status }));
        }
        assert!(worker.state.levels.is_empty());
    }

    #[test]
    fn a_tap_on_a_gone_app_applies_the_volumes_and_lets_the_hushed_copy_play() {
        let mut worker = Worker::new();
        audio_boost::hush(Some(MUSIC));

        assert_eq!(worker.start(), Some(TapError::ProcessesGone));

        assert!(worker.applied_again(MUSIC));
        assert!(worker.plays(MUSIC));
        assert!(worker.plays(CHAT));
        assert!(worker.state.catching_up.is_empty());
        assert!(!audio_boost::hush_pending());
        assert_eq!(worker.state.holds.len(), 2);
    }

    #[test]
    fn a_tap_on_a_gone_app_lets_every_copy_play_after_a_change_of_an_unknown_app() {
        let mut worker = Worker::new();
        audio_boost::hush(None);

        assert_eq!(worker.start(), Some(TapError::ProcessesGone));

        for pid in [MUSIC, CHAT] {
            assert!(worker.applied_again(pid));
            assert!(worker.plays(pid));
        }
        assert!(worker.state.catching_up.is_empty());
    }

    #[test]
    fn a_tap_on_a_gone_app_applies_nothing_again_without_a_hush() {
        let mut worker = Worker::new();

        assert_eq!(worker.start(), Some(TapError::ProcessesGone));

        for pid in [MUSIC, CHAT] {
            assert!(!worker.applied_again(pid));
            assert!(worker.plays(pid));
        }
    }

    #[test]
    fn a_failed_read_keeps_the_changed_copy_silent_until_a_read_succeeds() {
        let mut worker = Worker::new();
        worker.readable.store(false, Ordering::SeqCst);
        audio_boost::hush(Some(MUSIC));

        assert!(matches!(worker.start(), Some(TapError::Failed { .. })));
        assert!(!worker.plays(MUSIC));
        assert!(worker.plays(CHAT));

        worker.state.refresh();
        assert!(!worker.plays(MUSIC));

        worker.readable.store(true, Ordering::SeqCst);
        assert_eq!(worker.start(), Some(TapError::ProcessesGone));
        assert!(worker.applied_again(MUSIC));
        assert!(worker.plays(MUSIC));
    }
}
