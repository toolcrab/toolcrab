//! The mixer's pure rules: which apps get a row and in what order, how a dragged value snaps,
//! what the keys do, texts and heights. No gpui, so all of it is tested.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

use toolcrab_platform::equalizer::{BANDS, EqPreset, MAX_BAND_DB};

use super::eq_mode::EqMode;
use super::processing::LINE_HEIGHT;
use crate::service::{EqChoice, EqPoints, EqSetting, Presets};
use toolcrab_platform::{
    AudioSide, BoostProblem, ControlState, DefaultDevice, OutputDevice, TapError,
};
use toolcrab_ui::settings_page::setting_label;
use toolcrab_ui::{Lucide, Presentation, i18n, key, t, tokens};

use crate::service::{
    AudioApp, Denial, Lost, MAX_BALANCE, MAX_VOLUME, ReplayProblem, gain_of_percent, snap_balance,
};
use crate::{MixerLayout, SortMode};

/// The drag after a slider change on `row`: a drag of `row` goes on, else one begins with
/// `start()`. A change that is not part of a drag (`drags` false: an assistive technology's
/// step, which no release ends) ends any drag, so its start is never used again.
pub fn drag_after_change<R: PartialEq, S>(
    drag: Option<(R, S)>,
    row: R,
    drags: bool,
    start: impl FnOnce() -> S,
) -> Option<(R, S)> {
    match drag {
        _ if !drags => None,
        Some((dragged, start)) if dragged == row => Some((dragged, start)),
        _ => Some((row, start())),
    }
}

/// The app (row key) whose extra row slider is held after a change of it in the row `open`:
/// held only while a pointer or finger is down (`drags`); an assistive step holds nothing.
pub fn hold_after_change<K>(open: Option<K>, drags: bool) -> Option<K> {
    open.filter(|_| drags)
}

/// An extra row's slider held for the app with row key `held` stays held: a pointer or finger
/// is still down (`drags`) and that app's extra row is still the open one (`open`).
pub fn still_held<K: PartialEq>(held: Option<&K>, drags: bool, open: Option<&K>) -> bool {
    drags && held.is_some() && held == open
}

/// A dragged value this close to 100 % lands on 100 %.
pub const SNAP_ZONE: u16 = 3;
/// ← / → change the volume by this much; with ⇧ by [`FINE_STEP`].
pub const STEP: i32 = 5;
pub const FINE_STEP: i32 = 1;
/// How often levels are read while the mixer is on screen (12.5 Hz).
pub const LEVEL_REFRESH: Duration = Duration::from_millis(80);
/// How often the mixer is redrawn while a level indicator moves (30 Hz).
pub const ANIMATION_FRAME: Duration = Duration::from_micros(33_333);
/// The mixer counts as hidden when it has not been drawn for this long (another tab, or the popover
/// closed).
pub const SHOWN_WITHIN: Duration = Duration::from_millis(250);
/// Levels below this show no indicator at all.
pub const LEVEL_SHOWN: f32 = 0.02;
/// The shortest indicator bar, as a share of the full height, so a quiet sound stays visible.
pub const MIN_BAR: f32 = 0.15;
/// The mixer grows up to this many rows; more rows scroll.
pub const MAX_VISIBLE_ROWS: usize = 8;

/// The key that identifies a row: the app id's text, or the pid for an app without one.
pub fn row_key(app: &AudioApp) -> String {
    app.key().unwrap_or_else(|| format!("pid:{}", app.pid))
}

/// The name of `app` for a screen reader, which its row, strip and panel are groups of: the shown
/// one, or without one the app id or the process ([`crate::service::group`] names an app the same
/// way).
pub fn spoken_name(app: &AudioApp) -> String {
    if app.name.trim().is_empty() {
        app.key().unwrap_or_else(|| format!("Process {}", app.pid))
    } else {
        app.name.clone()
    }
}

/// The name of `app`'s volume slider for a screen reader.
pub fn app_volume_name(app: &AudioApp) -> String {
    t!("audio.row.volume_of", app = spoken_name(app))
}

/// The name of `side`'s volume slider for a screen reader.
pub fn device_volume_name(side: AudioSide) -> String {
    match side {
        AudioSide::Output => t!("audio.master.volume"),
        AudioSide::Input => t!("audio.master.microphone_volume"),
    }
}

/// The name of `app`'s balance slider for a screen reader.
pub fn app_balance_name(app: &AudioApp) -> String {
    t!("audio.row.balance_of", app = spoken_name(app))
}

/// The name of the output device's balance slider for a screen reader.
pub fn device_balance_name() -> String {
    t!("audio.master.balance")
}

/// The name of `app`'s equalizer block for a screen reader.
pub fn app_equalizer_name(app: &AudioApp) -> String {
    t!("audio.row.equalizer_of", app = spoken_name(app))
}

/// The name of the master's equalizer block for a screen reader.
pub fn master_equalizer_name() -> String {
    t!("audio.master.equalizer_name")
}

pub fn transport_icon(transport: toolcrab_platform::Transport) -> toolcrab_ui::Lucide {
    use toolcrab_platform::Transport::*;

    match transport {
        BuiltInSpeakers | Other => Lucide::Speaker,
        Headphones => Lucide::Headphones,
        Bluetooth => Lucide::Bluetooth,
        Usb => Lucide::Usb,
        Display => Lucide::Monitor,
        AirPlay => Lucide::Airplay,
        Virtual => Lucide::AudioLines,
        Aggregate => Lucide::Layers,
    }
}

/// One line of a device menu: the device (`None`: "System default"), its label, whether it is
/// the current choice, and whether it can be picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuLine {
    pub uid: Option<String>,
    pub label: String,
    pub checked: bool,
    pub enabled: bool,
}

/// The menu of an app's device button: "System default", every device, and a saved device
/// that is not connected (checked, not pickable).
pub fn app_device_menu(
    devices: &[toolcrab_platform::OutputDevice],
    chosen: Option<&crate::service::AppOutput>,
) -> Vec<MenuLine> {
    let mut lines = vec![MenuLine {
        uid: None,
        label: t!("audio.device.system_default"),
        checked: chosen.is_none(),
        enabled: true,
    }];
    lines.extend(devices.iter().map(|device| MenuLine {
        uid: Some(device.uid.clone()),
        label: device.name.clone(),
        checked: chosen.is_some_and(|chosen| chosen.uid == device.uid),
        enabled: true,
    }));
    if let Some(chosen) = chosen.filter(|chosen| !chosen.connected) {
        lines.push(MenuLine {
            uid: Some(chosen.uid.clone()),
            label: t!("audio.device.not_connected", name = chosen.name),
            checked: true,
            enabled: false,
        });
    }
    lines
}

/// The menu of the system output picker: every device, the default checked.
pub fn default_device_menu(
    devices: &[toolcrab_platform::OutputDevice],
    default: Option<&str>,
) -> Vec<MenuLine> {
    devices
        .iter()
        .map(|device| MenuLine {
            uid: Some(device.uid.clone()),
            label: device.name.clone(),
            checked: default == Some(device.uid.as_str()),
            enabled: true,
        })
        .collect()
}

pub fn app_device_tooltip(chosen: Option<&crate::service::AppOutput>) -> String {
    match chosen {
        None => t!("audio.device.plays_on_default"),
        Some(chosen) if chosen.connected => t!("audio.device.plays_on", name = chosen.name),
        Some(chosen) => t!("audio.device.gone", name = chosen.name),
    }
}

/// The locale key of the sentence for `error`; the step and the number are only in the log.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn tap_error_key(error: &TapError) -> &'static str {
    match error {
        TapError::ProcessesGone => toolcrab_ui::key!("audio.reason.processes_gone"),
        TapError::NoOutputDevice => toolcrab_ui::key!("audio.reason.no_output_device"),
        TapError::NoMicrophoneAccess | TapError::MicrophoneAccessPending => {
            toolcrab_ui::key!("audio.reason.no_microphone_access")
        }
        TapError::Refused { .. } => toolcrab_ui::key!("audio.reason.refused"),
        TapError::Failed { .. } | TapError::NoAudioThread => {
            toolcrab_ui::key!("audio.reason.failed")
        }
    }
}

/// Why `app` cannot be controlled, why its tap failed, or why its equalizer or its volume above
/// 100 % is not heard, in the user's language (the commands return the English
/// [`AudioApp::reason`]).
pub fn reason_label(app: &AudioApp) -> Option<String> {
    if let Some(denial) = app.denial {
        return Some(match denial {
            Denial::NoBundle => t!("audio.reason.no_bundle"),
            Denial::Toolcrab => t!("audio.reason.toolcrab"),
            Denial::CallApp => t!(
                "audio.reason.call_app",
                setting = setting_label("audio.allow_call_apps"),
                page = t!("settings.pages.audio")
            ),
            Denial::ProAudio => t!("audio.reason.pro_audio"),
        });
    }
    let tap = app.tap_error.as_ref().map(tap_error_key);
    tap.map(|key| t!(key)).or_else(|| {
        let percent = percent_text(100);
        let ReplayProblem { lost, why } = app.boost_problem?;
        Some(match (lost, why) {
            (Lost::Boost, BoostProblem::Helper) => {
                t!("audio.reason.boost.helper", percent = percent)
            }
            (Lost::Boost, BoostProblem::SeveralDevices) => {
                t!("audio.reason.boost.devices", percent = percent)
            }
            (Lost::Boost, BoostProblem::StartedToolcrab) => {
                t!("audio.reason.boost.toolcrab", percent = percent)
            }
            (Lost::Boost, BoostProblem::CaptureFailed) => {
                t!("audio.reason.boost.capture", percent = percent)
            }
            (Lost::Equalizer, BoostProblem::Helper) => t!("audio.reason.equalizer.helper"),
            (Lost::Equalizer, BoostProblem::SeveralDevices) => {
                t!("audio.reason.equalizer.devices")
            }
            (Lost::Equalizer, BoostProblem::StartedToolcrab) => {
                t!("audio.reason.equalizer.toolcrab")
            }
            (Lost::Equalizer, BoostProblem::CaptureFailed) => {
                t!("audio.reason.equalizer.capture")
            }
        })
    })
}

/// What of `app`'s setting is not heard and why, to be shown as visible text; `None` when all of
/// it is, and for an app that cannot be controlled (nothing of it is set here).
pub fn problem_label(app: &AudioApp) -> Option<String> {
    app.controllable.then(|| reason_label(app)).flatten()
}

/// The default device of one side as the pickers and the widget show it.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CurrentDevice {
    Listed(OutputDevice),
    /// There is none, or it is not in the list.
    None,
    /// The system did not say whether there is one.
    Unread,
}

impl CurrentDevice {
    pub fn of(default: &DefaultDevice, devices: &[OutputDevice]) -> Self {
        let uid = match default {
            DefaultDevice::Present(uid) => uid,
            DefaultDevice::Missing => return CurrentDevice::None,
            DefaultDevice::Failed(_) => return CurrentDevice::Unread,
        };
        let listed = devices.iter().find(|device| device.uid == *uid);
        listed
            .cloned()
            .map_or(CurrentDevice::None, CurrentDevice::Listed)
    }

    pub fn output_icon(&self) -> Lucide {
        match self {
            CurrentDevice::Listed(device) => transport_icon(device.transport),
            CurrentDevice::None | CurrentDevice::Unread => Lucide::Speaker,
        }
    }
}

/// The output picker's tooltip; without `choosable` (the system's default device cannot be
/// chosen here) it only names the device.
pub fn output_tooltip(current: &CurrentDevice, choosable: bool) -> String {
    match current {
        CurrentDevice::Unread => t!("audio.output.unread_tooltip"),
        _ if !choosable => t!("audio.output.plain_tooltip", name = output_name(current)),
        CurrentDevice::Listed(device) => t!("audio.output.tooltip", name = device.name),
        CurrentDevice::None => t!("audio.output.none_tooltip"),
    }
}

/// The label of the output picker and the output widget.
pub fn output_name(current: &CurrentDevice) -> String {
    match current {
        CurrentDevice::Listed(device) => device.name.clone(),
        CurrentDevice::None => t!("audio.output.none"),
        CurrentDevice::Unread => t!("audio.output.unread"),
    }
}

/// The output widget's tooltip; without `choosable` it only names the device.
pub fn output_widget_tooltip(current: &CurrentDevice, choosable: bool) -> String {
    match current {
        CurrentDevice::Listed(device) if choosable => {
            t!("audio.output.widget_tooltip", name = device.name)
        }
        CurrentDevice::None if choosable => t!("audio.output.widget_none_tooltip"),
        _ => output_tooltip(current, choosable),
    }
}

/// The rows in the user's order: the keys of `manual` that are shown now, in that order, then
/// the other shown rows in their `automatic` order. An empty `manual` keeps `automatic`.
pub fn with_manual_order(manual: &[String], automatic: &[String]) -> Vec<String> {
    let mut order: Vec<String> =
        manual
            .iter()
            .filter(|key| automatic.contains(key))
            .fold(Vec::new(), |mut order, key| {
                if !order.contains(key) {
                    order.push(key.clone());
                }
                order
            });
    order.extend(
        automatic
            .iter()
            .filter(|key| !order.contains(key))
            .cloned()
            .collect::<Vec<_>>(),
    );
    order
}

/// The list to save after the shown rows were put in `shown` order: those rows (without rows that
/// have no app id), then the saved keys of apps not shown now, so an app that comes back keeps its
/// place.
pub fn saved_order(shown: &[String], previous: &[String]) -> Vec<String> {
    let mut saved: Vec<String> = shown
        .iter()
        .filter(|key| !key.starts_with("pid:"))
        .cloned()
        .collect();
    saved.extend(
        previous
            .iter()
            .filter(|key| !shown.contains(key))
            .cloned()
            .collect::<Vec<_>>(),
    );
    saved
}

/// Only regular apps get a row; daemons and helpers without an owning app do not.
pub fn is_listed(app: &AudioApp) -> bool {
    app.has_owner
}

/// True when the app's own setting differs from the default: volume changed, muted, off centre or
/// an equalizer of its own that is not flat. The curve of a master it follows does not count.
fn is_changed(app: &AudioApp) -> bool {
    let own_equalizer = app.equalizer_own.is_some() && EqShown::of_app(app).on();
    volume_changed(app) || balance_changed(app.balance) || own_equalizer
}

/// The row keys in display order. `previous` is the order already shown: its rows keep their
/// places for as long as the popover is open, rows of apps that quit drop out and new apps go
/// to the end. Nothing else moves a row (not sound, a volume change or a stream starting); the
/// level bars show what plays. Without `previous` (the mixer is shown for the first time in
/// this popover) the rows are sorted: changed or muted first, then apps with an open stream,
/// then by name (case-insensitive), then by key.
pub fn mixer_order(apps: &[AudioApp], previous: Option<&[String]>) -> Vec<String> {
    let mut listed: Vec<&AudioApp> = apps.iter().filter(|app| is_listed(app)).collect();
    listed.sort_by_cached_key(|app| {
        (
            !is_changed(app),
            !app.playing,
            app.name.to_lowercase(),
            row_key(app),
        )
    });
    let sorted: Vec<String> = listed.into_iter().map(row_key).collect();
    let Some(previous) = previous else {
        return sorted;
    };
    let mut order: Vec<String> = previous
        .iter()
        .filter(|key| sorted.contains(key))
        .cloned()
        .collect();
    for key in sorted {
        if !order.contains(&key) {
            order.push(key);
        }
    }
    order
}

/// In "playing apps first", an app stays in the playing group this long after it goes silent,
/// so pauses between tracks do not reshuffle the rows.
pub const AUDIBLE_HOLD: Duration = Duration::from_secs(5);
/// In "playing apps first", rows change groups at most this often.
pub const REGROUP_EVERY: Duration = Duration::from_secs(1);

/// How the mute-all button looks for an output mute state: (tooltip, muted look, disabled).
/// Without an output device, for a device without a mute control and for one whose control could
/// not be read the button is disabled and says which of the three it is.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
pub fn mute_all_button(
    output_mute: &ControlState<bool>,
    output: &DefaultDevice,
) -> (String, bool, bool) {
    match output_mute {
        ControlState::Present(true) => (t!("audio.quick.unmute_all"), true, false),
        ControlState::Present(false) => (t!("audio.quick.mute_all"), false, false),
        ControlState::Absent if *output == DefaultDevice::Missing => {
            (t!("audio.output.none"), false, true)
        }
        ControlState::Absent => (t!("audio.quick.no_mute_control"), false, true),
        ControlState::Failed(_) => (t!("audio.quick.unread_mute_control"), false, true),
    }
}

/// Like [`mute_all_button`], for the microphone.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
pub fn mic_button(input_mute: &ControlState<bool>, input: &DefaultDevice) -> (String, bool, bool) {
    match input_mute {
        ControlState::Present(true) => (t!("audio.quick.mic_unmute"), true, false),
        ControlState::Present(false) => (t!("audio.quick.mic_mute_tooltip"), false, false),
        ControlState::Absent if *input == DefaultDevice::Missing => {
            (t!("audio.input.none"), false, true)
        }
        ControlState::Absent => (t!("audio.quick.no_mic_control"), false, true),
        ControlState::Failed(_) => (t!("audio.quick.unread_mic_control"), false, true),
    }
}

pub fn sort_tooltip(mode: SortMode) -> String {
    match mode {
        SortMode::ActiveFirst => t!("audio.mixer.sort_on"),
        SortMode::Fixed => t!("audio.mixer.sort_off"),
    }
}

/// Group of a row in "playing apps first": 0 playing (heard within [`AUDIBLE_HOLD`]), 1 changed or
/// muted, 2 the rest. Playing wins over changed.
pub fn active_group(heard_recently: bool, app: &AudioApp) -> u8 {
    if heard_recently {
        0
    } else if is_changed(app) {
        1
    } else {
        2
    }
}

/// The mixer's row order for one popover, in either sort mode. Pure: the caller passes the
/// clock, which apps are audible now and whether a row control is held.
#[derive(Debug, Default)]
pub struct MixerOrder {
    /// The mode of the last call; `None` before the first.
    mode: Option<SortMode>,
    order: Vec<String>,
    /// When each app was last audible.
    heard_at: HashMap<String, Instant>,
    /// The group each row is shown in now ("playing apps first").
    groups: BTreeMap<String, u8>,
    regrouped_at: Option<Instant>,
}

impl MixerOrder {
    /// The row keys in display order now.
    /// - [`SortMode::Fixed`]: as [`mixer_order`]: sorted at the first call (and when switched to),
    ///   then fixed.
    /// - [`SortMode::ActiveFirst`]: by [`active_group`], then name, then key. Rows never move while
    ///   `held` (a slider or another row control is pressed; new rows go to the end meanwhile), and
    ///   groups change at most once per [`REGROUP_EVERY`].
    ///
    /// Switching the mode sorts once at once.
    pub fn update(
        &mut self,
        mode: SortMode,
        apps: &[AudioApp],
        audible: &BTreeSet<String>,
        now: Instant,
        held: bool,
    ) -> &[String] {
        let switched = self.mode != Some(mode);
        self.mode = Some(mode);
        for key in audible {
            self.heard_at.insert(key.clone(), now);
        }
        match mode {
            SortMode::Fixed => {
                let previous = (!switched).then_some(self.order.as_slice());
                self.order = mixer_order(apps, previous);
            }
            SortMode::ActiveFirst if held && !switched => {
                self.order = mixer_order(apps, Some(&self.order));
            }
            SortMode::ActiveFirst => self.regroup(apps, now, switched),
        }
        &self.order
    }

    fn regroup(&mut self, apps: &[AudioApp], now: Instant, switched: bool) {
        let limited = !switched
            && self
                .regrouped_at
                .is_some_and(|at| now.saturating_duration_since(at) < REGROUP_EVERY);
        let mut groups = BTreeMap::new();
        let mut moved = false;
        let mut listed: Vec<(u8, String, String)> = Vec::new();
        for app in apps.iter().filter(|app| is_listed(app)) {
            let key = row_key(app);
            let heard = self
                .heard_at
                .get(&key)
                .is_some_and(|at| now.saturating_duration_since(*at) <= AUDIBLE_HOLD);
            let wanted = active_group(heard, app);
            let group = match self.groups.get(&key) {
                Some(&shown) if limited => shown,
                Some(&shown) => {
                    moved |= shown != wanted;
                    wanted
                }
                None => wanted,
            };
            groups.insert(key.clone(), group);
            listed.push((group, app.name.to_lowercase(), key));
        }
        if moved || switched {
            self.regrouped_at = Some(now);
        }
        listed.sort();
        self.groups = groups;
        self.order = listed.into_iter().map(|(_, _, key)| key).collect();
    }
}

/// The volume a dragged slider value stands for: rounded, kept in 0–200, and pulled to 100 within
/// [`SNAP_ZONE`] on either side.
pub fn snap(value: f32) -> u16 {
    if !value.is_finite() {
        return 100;
    }
    let volume = value.round().clamp(0.0, f32::from(MAX_VOLUME)) as u16;
    if volume.abs_diff(100) <= SNAP_ZONE {
        100
    } else {
        volume
    }
}

/// `volume` moved by `delta` points (a key press), kept in 0–`max`. Keys do not snap, so ⇧→
/// from 100 reaches 101.
pub fn step(volume: u16, delta: i32, max: u16) -> u16 {
    (i32::from(volume) + delta).clamp(0, i32::from(max)) as u16
}

/// The percent label, such as "85%".
pub fn percent_text(volume: u16) -> String {
    i18n::percent(f64::from(volume))
}

/// Above 100 % the sound is amplified (and can clip).
pub fn is_boosted(volume: u16) -> bool {
    volume > 100
}

/// The row shows its volume as amplified: above 100 % and the boost in effect (else the app
/// plays at 100 % and the reason is shown instead).
pub fn shows_boost(app: &AudioApp) -> bool {
    is_boosted(app.volume) && app.boost_problem.is_none()
}

/// The volume above 100 % is not in effect; one up to 100 % stays in effect when only the equalizer
/// is lost.
pub fn boost_lost(app: &AudioApp) -> bool {
    is_boosted(app.volume) && app.boost_problem.is_some()
}

/// The reset button shows only when there is something to reset.
pub fn shows_reset(app: &AudioApp) -> bool {
    volume_changed(app)
}

/// `app`'s volume is set to change its sound: it is not at 100 %, or the app is muted. A device's
/// volume has no such neutral value, so it never counts as a change.
pub fn volume_changed(app: &AudioApp) -> bool {
    app.volume != 100 || app.muted
}

/// An app's or a device's `balance` is set to change the sound: it is off the centre.
pub fn balance_changed(balance: i32) -> bool {
    balance != 0
}

/// `app` has its own output device, also while that device is away.
pub fn output_changed(app: &AudioApp) -> bool {
    app.output.is_some()
}

/// [`volume_changed`], and it is heard now: not while the app's tap failed (it plays untouched),
/// nor at a volume above 100 % that plays at 100 %.
pub fn volume_heard(app: &AudioApp) -> bool {
    volume_changed(app) && app.tap_error.is_none() && !boost_lost(app)
}

/// `app`'s [`balance_changed`], and it is heard now: not while the app's tap failed.
pub fn balance_heard(app: &AudioApp) -> bool {
    balance_changed(app.balance) && app.tap_error.is_none()
}

/// [`output_changed`], and `app` plays there now: while its device is away or its tap failed, it
/// plays on the system default.
pub fn output_heard(app: &AudioApp) -> bool {
    output_changed(app)
        && app.tap_error.is_none()
        && app.output.as_ref().is_some_and(|output| output.connected)
}

pub fn mute_tooltip(muted: bool) -> String {
    if muted {
        t!("audio.row.unmute")
    } else {
        t!("audio.row.mute")
    }
}

/// True when some tap was refused, which usually means the audio-capture permission is missing.
pub fn permission_refused(apps: &[AudioApp]) -> bool {
    apps.iter()
        .any(|app| matches!(app.tap_error, Some(TapError::Refused { .. })))
}

/// The selection after moving `delta` rows in `order`: none selected starts at the first row
/// (down) or the last (up); the ends do not wrap. A selection that is gone starts over.
pub fn move_selection(order: &[String], selected: Option<&str>, delta: isize) -> Option<String> {
    if order.is_empty() {
        return None;
    }
    let last = order.len() - 1;
    let index = match selected.and_then(|key| order.iter().position(|k| k == key)) {
        Some(index) => index.saturating_add_signed(delta).min(last),
        None if delta < 0 => last,
        None => 0,
    };
    Some(order[index].clone())
}

/// The position of row `key` among the list's children, where the extra row (balance or
/// equalizer) of the row `extra_open` follows it (`None`: not in `order`).
pub fn list_index(order: &[String], key: &str, extra_open: Option<&str>) -> Option<usize> {
    let index = order.iter().position(|k| k == key)?;
    let above = extra_open
        .and_then(|open| order.iter().position(|k| k == open))
        .is_some_and(|open| open < index);
    Some(index + usize::from(above))
}

/// True while the section is on screen: it was drawn within [`SHOWN_WITHIN`].
pub fn on_screen(since_drawn: Duration) -> bool {
    since_drawn < SHOWN_WITHIN
}

/// The indicator's movement repeats after this many seconds; every wave period divides it.
pub const BAR_LOOP: f32 = 6.0;

/// Two waves per bar, (period in seconds, phase in radians), different for each bar so the
/// bars move out of step.
const BAR_WAVES: [[(f32, f32); 2]; 3] = [
    [(0.75, 0.0), (2.0, 1.3)],
    [(0.6, 2.1), (1.5, 0.4)],
    [(1.0, 4.0), (1.2, 2.7)],
];

/// The time for [`bar_heights`] after `elapsed` since any fixed start: wrapped to [`BAR_LOOP`], so
/// it keeps its precision however long the app runs.
pub fn bar_time(elapsed: Duration) -> f32 {
    (elapsed.as_secs_f64() % f64::from(BAR_LOOP)) as f32
}

/// The three bar heights of the level indicator at `time` seconds (shares of its full height, left,
/// middle, right), or `None` below [`LEVEL_SHOWN`]: a silent app shows no indicator. Each bar
/// swings between [`MIN_BAR`] and a top that grows with `level` (the smoothed level, 0..=1, already
/// on a decibel scale), so loud sound moves the bars widely and quiet sound barely.
pub fn bar_heights(level: f32, time: f32) -> Option<[f32; 3]> {
    if level.is_nan() || level < LEVEL_SHOWN {
        return None;
    }
    let level = level.min(1.0);
    let time = if time.is_finite() { time } else { 0.0 };
    Some(BAR_WAVES.map(|waves| {
        let wave: f32 = waves
            .iter()
            .map(|&(period, phase)| (std::f32::consts::TAU * time / period + phase).sin())
            .sum();
        let swing = 0.5 + wave / 4.0;
        MIN_BAR + (1.0 - MIN_BAR) * level * swing
    }))
}

/// The spectrum meter of a narrow row: one bar per band of [`crate::service::spectrum::BANDS`], low
/// frequencies at the left.
pub const METER_BARS: usize = crate::service::spectrum::BANDS;
/// A meter bar's width and the space between two bars.
pub const METER_BAR_WIDTH: f32 = 3.0;
pub const METER_BAR_GAP: f32 = 1.0;
/// The meter's fixed width.
pub const METER_WIDTH: f32 =
    METER_BARS as f32 * METER_BAR_WIDTH + (METER_BARS - 1) as f32 * METER_BAR_GAP;
/// The meter's full height (it sits on the button line).
pub const METER_HEIGHT: f32 = 12.0;
/// The least space between the meter and the buttons on the narrow button line.
pub const METER_BUTTONS_GAP: f32 = 8.0;
/// How fast a shown band falls towards a lower reading, per second (0–1 scale): from full to
/// nothing in half a second. A higher reading shows at once.
pub const BAND_FALL_PER_SECOND: f32 = 2.0;

/// The shown bands after `elapsed` since they were last moved towards `target` (the latest
/// reading): each one rises to its target at once and falls by at most [`BAND_FALL_PER_SECOND`];
/// all stay in 0..=1, and a target that is not a number counts as 0.
pub fn smooth_bands(
    shown: &[f32; METER_BARS],
    target: &[f32; METER_BARS],
    elapsed: Duration,
) -> [f32; METER_BARS] {
    let fall = BAND_FALL_PER_SECOND * elapsed.as_secs_f32();
    std::array::from_fn(|band| {
        let target = if target[band].is_nan() {
            0.0
        } else {
            target[band].clamp(0.0, 1.0)
        };
        let shown = if shown[band].is_nan() {
            0.0
        } else {
            shown[band]
        };
        (shown - fall).max(target).clamp(0.0, 1.0)
    })
}

/// One meter bar: its height as a share of [`METER_HEIGHT`] (at least [`MIN_BAR`], so silence is a
/// flat line) and whether it is lit (its band is at least [`LEVEL_SHOWN`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterBar {
    pub height: f32,
    pub lit: bool,
}

/// The meter's bars for the shown `bands` (0..=1, clamped; not a number is 0).
pub fn meter_bars(bands: &[f32; METER_BARS]) -> [MeterBar; METER_BARS] {
    bands.map(|band| {
        let band = if band.is_nan() {
            0.0
        } else {
            band.clamp(0.0, 1.0)
        };
        MeterBar {
            height: MIN_BAR + (1.0 - MIN_BAR) * band,
            lit: band >= LEVEL_SHOWN,
        }
    })
}

/// Height of the mixer's header row (the output picker) and the gap under it.
pub const HEADER_HEIGHT: f32 = tokens::ICON_BUTTON + tokens::GAP;
/// Height of the divider row between the device rows and the apps (a line ending in the
/// sort button) and the gap under it.
pub const DIVIDER_ROW_HEIGHT: f32 = tokens::ICON_BUTTON + tokens::GAP;
/// The popover may grow to this share of the visible screen for the mixer (other sections keep
/// [`tokens::POPOVER_MAX_SCREEN_FRACTION`]): the device rows take a fixed part of it.
pub const POPOVER_SCREEN_FRACTION: f32 = 2.0 / 3.0;

/// How an app's row is laid out, chosen by the mixer's width ([`row_layout`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowLayout {
    /// Two lines: grip, icon, name, slider and percent; under them the buttons, at the right.
    Narrow,
    /// One line with the buttons at the right.
    Wide,
}

/// Width of an app's name in a wide row (with its level indicator) and in a narrow one;
/// longer names end in "…".
pub const NAME_WIDTH: f32 = 110.0;
pub const NARROW_NAME_WIDTH: f32 = 80.0;
/// Wide enough for "200%" in the monospaced font.
pub const PERCENT_WIDTH: f32 = 32.0;
/// Wide enough for "(−40 dB)" after the percent of a wide app row.
pub const DB_WIDTH: f32 = 56.0;
/// The space at each side of a row (`px_1`) and between its parts (`gap_1`).
pub const ROW_PADDING: f32 = 4.0;
pub const ROW_PART_GAP: f32 = 4.0;

/// The button slots of an app row. Reset, balance and mute always have one; these have one only
/// where the system offers the function. A slot keeps its place in a row that hides its button.
///
/// Decision record: `docs/adr/0034-audio-mixer-layout.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowSlots {
    pub equalizer: bool,
    /// The app's output device.
    pub device: bool,
    /// Play / pause of the app's own player.
    pub playback: bool,
}

impl RowSlots {
    pub fn of(capabilities: &toolcrab_platform::Capabilities) -> Self {
        use toolcrab_platform::Capability;
        Self {
            equalizer: capabilities.offers(Some(Capability::AppEqualizer)),
            device: capabilities.offers(Some(Capability::AppOutput)),
            playback: capabilities.offers(Some(Capability::PerAppPlayback)),
        }
    }

    pub fn count(self) -> usize {
        const ALWAYS: usize = 3;
        ALWAYS + usize::from(self.equalizer) + usize::from(self.device) + usize::from(self.playback)
    }

    /// The width of all slots and the gaps between them.
    pub fn width(self) -> f32 {
        let count = self.count() as f32;
        count * tokens::ICON_BUTTON + (count - 1.0) * ROW_PART_GAP
    }
}

/// The slider is never narrower than this in the wide layout.
pub const MIN_WIDE_SLIDER: f32 = 120.0;
/// The narrowest mixer whose rows are one line: the padding, the grip, icon and name with their two
/// gaps, the slider at [`MIN_WIDE_SLIDER`], the percent, the dB, the buttons of `slots` with their
/// gaps and the four gaps between the row's parts.
pub fn wide_row_min_width(slots: RowSlots) -> f32 {
    2.0 * ROW_PADDING
        + toolcrab_ui::sortable::GRIP_SIZE
        + tokens::APP_ICON
        + NAME_WIDTH
        + 2.0 * ROW_PART_GAP
        + MIN_WIDE_SLIDER
        + PERCENT_WIDTH
        + DB_WIDTH
        + slots.width()
        + 4.0 * ROW_PART_GAP
}
/// The narrow layout's first line (the slider is 24 high) and its button line.
pub const NARROW_LINE_HEIGHT: f32 = 28.0;
pub const BUTTON_LINE_HEIGHT: f32 = tokens::ICON_BUTTON;
/// The space between two narrow rows, so each two-line row reads as one item.
pub const NARROW_ROW_GAP: f32 = 6.0;

/// The layout of rows with `slots` in a mixer `width` points wide (zero or not a number: narrow).
pub fn row_layout(width: f32, slots: RowSlots) -> RowLayout {
    if width >= wide_row_min_width(slots) {
        RowLayout::Wide
    } else {
        RowLayout::Narrow
    }
}

/// Height of one app row.
pub fn row_height(layout: RowLayout) -> f32 {
    match layout {
        RowLayout::Narrow => NARROW_LINE_HEIGHT + BUTTON_LINE_HEIGHT,
        RowLayout::Wide => tokens::MIXER_ROW_HEIGHT,
    }
}

/// The space between two rows of the list (also above an open balance row).
pub fn row_gap(layout: RowLayout) -> f32 {
    match layout {
        RowLayout::Narrow => NARROW_ROW_GAP,
        RowLayout::Wide => tokens::ROW_GAP,
    }
}

/// Height of the mixer for `rows` rows (at most [`MAX_VISIBLE_ROWS`], more scroll) in `layout`,
/// with or without the permission notice, with the header and the divider row (the device rows and
/// the balance rows are added by the caller).
pub fn mixer_height(rows: usize, notice: bool, layout: RowLayout) -> f32 {
    let list = match rows.min(MAX_VISIBLE_ROWS) {
        0 => tokens::EMPTY_STATE_HEIGHT,
        rows => rows as f32 * row_height(layout) + (rows - 1) as f32 * row_gap(layout),
    };
    let notice = if notice {
        tokens::NOTICE_HEIGHT + tokens::GAP
    } else {
        0.0
    };
    HEADER_HEIGHT + DIVIDER_ROW_HEIGHT + notice + list
}

/// The output's balance row under the speakers row: one control high.
pub const BALANCE_ROW_HEIGHT: f32 = tokens::ICON_BUTTON;

/// The height the balance row adds to the mixer (with the gap below it) while it is shown.
pub fn balance_row_space(shown: bool) -> f32 {
    if shown {
        BALANCE_ROW_HEIGHT + tokens::GAP
    } else {
        0.0
    }
}

/// The balance button for the device's `balance`, `open` when its balance row is shown: `None`
/// hides it (the device has none), `Some(true)` lights it (open).
pub fn balance_button(balance: Option<i32>, open: bool) -> Option<bool> {
    balance.map(|_| open)
}

/// The height an app's balance row adds to the list of rows in `layout` (with the gap above
/// it) while it is shown.
pub fn app_balance_row_space(shown: bool, layout: RowLayout) -> f32 {
    if shown {
        BALANCE_ROW_HEIGHT + row_gap(layout)
    } else {
        0.0
    }
}

/// The balance button of `app`'s row, `open` when its balance row is shown: `None` when the
/// app cannot be controlled (like its device button), `Some(true)` lit (open).
pub fn row_balance_button(app: &AudioApp, open: bool) -> Option<bool> {
    app.controllable.then_some(open)
}

/// The extra row that opens under an app's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppExtra {
    Balance,
    Equalizer,
}

/// The one extra row open in the mixer, shared by every view: opening one closes the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtraRow {
    /// The output's balance row under the speakers row.
    DeviceBalance,
    /// The master equalizer's row under the speakers row.
    MasterEqualizer,
    /// An app's balance or equalizer row under the row of this row key.
    App(String, AppExtra),
}

impl ExtraRow {
    /// The app row key and the extra row, when it is an app's.
    pub fn app(&self) -> Option<(&str, AppExtra)> {
        match self {
            Self::App(key, extra) => Some((key, *extra)),
            _ => None,
        }
    }

    /// Whose equalizer this row shows, when it is an equalizer row.
    pub fn equalizer(&self) -> Option<EqTarget> {
        match self {
            Self::MasterEqualizer => Some(EqTarget::Master),
            Self::App(key, AppExtra::Equalizer) => Some(EqTarget::App(key.clone())),
            _ => None,
        }
    }
}

/// The extra row open after a click on the button of `clicked`, with `open` open before: the
/// same one again closes it, any other takes the place of the one open.
pub fn toggle_extra(open: Option<ExtraRow>, clicked: ExtraRow) -> Option<ExtraRow> {
    (open.as_ref() != Some(&clicked)).then_some(clicked)
}

/// Whose equalizer a row or a panel shows: the master (what every following app plays) or one
/// app, by its row key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EqTarget {
    Master,
    App(String),
}

impl EqTarget {
    /// The target of strip `key`: the speakers strip stands for the master.
    pub fn of_strip(key: &str) -> Self {
        if key == SPEAKERS_STRIP {
            Self::Master
        } else {
            Self::App(key.to_string())
        }
    }
}

/// A chip of an equalizer row: "Default" (an app follows the master) or a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqChip {
    Default,
    Choice(EqChoice),
}

impl EqChip {
    /// A short id for element ids: `default`, the choice's id, or `saved-3` for the user's
    /// preset 3, whatever its curve.
    pub fn id(self) -> String {
        match self {
            Self::Default => "default".into(),
            Self::Choice(EqChoice::Saved(saved)) => format!("saved-{}", saved.id),
            Self::Choice(choice) => choice.id().into(),
        }
    }

    /// The chip's whole name, on screen and for a screen reader; `presets` has the user's.
    pub fn label(self, presets: &Presets) -> String {
        match self {
            Self::Default => t!("audio.equalizer.default"),
            Self::Choice(choice) => preset_label(choice, presets),
        }
    }

    /// What "Default" does, as its tooltip and for a screen reader; the others have none.
    pub fn description(self) -> Option<String> {
        matches!(self, Self::Default).then(|| t!("audio.equalizer.default_tooltip"))
    }

    /// The whole name of a user's preset, which the chip may cut, as a tooltip only: a screen
    /// reader has it already as the chip's name. The others have none.
    pub fn name_tooltip(self, presets: &Presets) -> Option<String> {
        matches!(self, Self::Choice(EqChoice::Saved(_))).then(|| self.label(presets))
    }

    /// The chip with the curve `presets` has for it now; `None` for a preset that is deleted.
    pub fn current(self, presets: &Presets) -> Option<Self> {
        match self {
            Self::Default => Some(self),
            Self::Choice(choice) => presets.resolve(choice).map(Self::Choice),
        }
    }
}

/// One target's equalizer as its row shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EqShown {
    /// The target's own choice; `None` while an app follows the master.
    pub own: Option<EqChoice>,
    /// The choice that plays: the own one, or the master's while an app follows it.
    pub playing: EqChoice,
    /// The curve that plays, dB per band.
    pub bands: [i8; BANDS],
    /// The points that play; none under a preset or the custom curve.
    pub points: EqPoints,
    /// The row offers "Default": an app's does, the master's not.
    pub follow_offered: bool,
}

impl EqShown {
    /// What `app`'s equalizer row shows: its own choice (`None`: it follows the master).
    pub fn of_app(app: &AudioApp) -> Self {
        Self {
            own: app.equalizer_own,
            playing: app.equalizer,
            bands: app.equalizer_bands,
            points: app.equalizer_points,
            follow_offered: true,
        }
    }

    /// What the master's equalizer row shows: its choice, with no "Default" chip.
    pub fn of_master(master: EqSetting) -> Self {
        Self {
            own: Some(master.choice),
            playing: master.choice,
            bands: master.bands(),
            points: master.playing_points(),
            follow_offered: false,
        }
    }

    /// The chip of what the target chose; its own points have none by themselves.
    pub fn picked(&self) -> EqChip {
        self.own.map_or(EqChip::Default, EqChip::Choice)
    }

    /// The chips in order ("Default" where offered, the built-in presets, "Custom", the user's
    /// `presets`), each with whether it is selected: "Default" while following, else the own
    /// choice's. "Custom" stands for the own curve of `mode`.
    ///
    /// Decision record: `docs/adr/0035-audio-presets-in-the-mixer.md`.
    pub fn chips(&self, mode: EqMode, presets: &Presets) -> Vec<(EqChip, bool)> {
        let picked = if self.own == Some(mode.own_choice()) {
            EqChip::Choice(EqChoice::Custom)
        } else {
            self.picked()
        };
        let picked = picked.id();
        let saved = presets.list().iter().map(|preset| preset.saved().into());
        let choices = EqPreset::ALL
            .into_iter()
            .map(EqChoice::Preset)
            .chain([EqChoice::Custom])
            .chain(saved)
            .map(EqChip::Choice);
        self.follow_offered
            .then_some(EqChip::Default)
            .into_iter()
            .chain(choices)
            .map(|chip| (chip, chip.id() == picked))
            .collect()
    }

    /// The row's cells while the user has this many `presets`: the chips, "Save preset",
    /// "Edit presets" once there is one, then "Reset".
    pub fn cells(&self, presets: usize) -> usize {
        if self.follow_offered {
            app_eq_cells(presets)
        } else {
            master_eq_cells(presets)
        }
    }

    /// True when the curve that plays is not flat.
    pub fn on(&self) -> bool {
        self.bands.iter().any(|&db| db != 0) || !self.points.curve().is_flat()
    }

    /// True when "Reset" has work: the target plays its own curve of `mode`, and a band is off
    /// 0 dB or there is a point, at 0 dB too. Under a preset, or while following the master, it
    /// never has.
    pub fn reset_enabled(&self, mode: EqMode) -> bool {
        self.own == Some(mode.own_choice())
            && match mode {
                EqMode::Sliders => self.on(),
                EqMode::Points => !self.points.is_empty(),
            }
    }
}

/// The equalizer button of `app`'s row on a system that offers an app equalizer, `open` when
/// its equalizer row is shown: `None` when the app cannot be controlled, `Some(true)` lit (open).
pub fn row_equalizer_button(app: &AudioApp, open: bool) -> Option<bool> {
    app.controllable.then_some(open)
}

/// The speakers row's equalizer button for the master: `None` hides it (`offered` false: no app
/// equalizer here, or the master is turned off), `Some(true)` lit (its row is open).
pub fn master_equalizer_button(offered: bool, open: bool) -> Option<bool> {
    offered.then_some(open)
}

/// The tooltip of the speakers row's equalizer button: "Equalizer for all apps: Rock".
pub fn master_equalizer_tooltip(choice: EqChoice, presets: &Presets) -> String {
    t!(
        "audio.master.equalizer",
        preset = preset_label(choice, presets)
    )
}

/// The choice's name on screen: "Flat", "Bass boost", "Custom", or the name `presets` has for a
/// user's preset ("Custom" for a deleted one, whose sound its users keep as that).
pub fn preset_label(choice: EqChoice, presets: &Presets) -> String {
    match choice {
        EqChoice::Preset(EqPreset::Flat) => t!("audio.equalizer.flat"),
        EqChoice::Preset(EqPreset::Rock) => t!("audio.equalizer.rock"),
        EqChoice::Preset(EqPreset::Pop) => t!("audio.equalizer.pop"),
        EqChoice::Preset(EqPreset::Jazz) => t!("audio.equalizer.jazz"),
        EqChoice::Preset(EqPreset::Classical) => t!("audio.equalizer.classical"),
        EqChoice::Preset(EqPreset::BassBoost) => t!("audio.equalizer.bass_boost"),
        EqChoice::Preset(EqPreset::TrebleBoost) => t!("audio.equalizer.treble_boost"),
        EqChoice::Preset(EqPreset::Vocal) => t!("audio.equalizer.vocal"),
        EqChoice::Saved(saved) => presets.get(saved.id).map_or_else(
            || t!("audio.equalizer.custom"),
            |preset| preset.name.clone(),
        ),
        EqChoice::Custom => t!("audio.equalizer.custom"),
        EqChoice::Points => t!("audio.equalizer.points"),
    }
}

/// The master's equalizer row's cells while the user has this many `presets`: the built-in
/// presets, "Custom", the user's, "Save preset", "Edit presets" once there is one, then "Reset"
/// (no "Default").
pub fn master_eq_cells(presets: usize) -> usize {
    EqPreset::ALL.len() + 1 + presets + 2 + usize::from(presets > 0)
}

/// An app's equalizer row's cells while the user has this many `presets`: "Default", then the
/// master's cells.
pub fn app_eq_cells(presets: usize) -> usize {
    1 + master_eq_cells(presets)
}

/// The tooltip of `app`'s equalizer button: "Equalizer: Rock"; "Default" for an app the master
/// does not reach, not the master's choice.
pub fn row_equalizer_tooltip(app: &AudioApp, presets: &Presets) -> String {
    let chip = if app.follows_in_vain() {
        EqChip::Default
    } else {
        EqChip::Choice(app.equalizer)
    };
    t!("audio.row.equalizer", preset = chip.label(presets))
}

/// An equalizer cell (a chip or "Reset") is never narrower than this, so the longest built-in
/// names still fit; a user's longer one is cut.
pub const EQ_CHIP_MIN_WIDTH: f32 = 96.0;

/// An equalizer row's lines for `cells` cells in a mixer `width` points wide, and the cells
/// on each line (the last may hold fewer): as few lines as the cells' least width allows, the
/// cells spread evenly over them. Zero or not a number: one cell per line.
pub fn equalizer_lines(cells: usize, width: f32) -> (usize, usize) {
    let cells = cells.max(1);
    let room = width - 2.0 * ROW_PADDING + ROW_PART_GAP;
    let fit = ((room / (EQ_CHIP_MIN_WIDTH + ROW_PART_GAP)) as usize).clamp(1, cells);
    let lines = cells.div_ceil(fit);
    (lines, cells.div_ceil(lines))
}

/// An equalizer row's own height with `cells` cells in a mixer `width` points wide: its cell lines
/// and the band sliders. Its state line comes on top ([`super::processing::line_space`]).
pub fn equalizer_row_height(cells: usize, width: f32) -> f32 {
    let (lines, _) = equalizer_lines(cells, width);
    lines as f32 * (BALANCE_ROW_HEIGHT + ROW_PART_GAP) + EQ_SLIDERS_HEIGHT
}

/// The own height of an equalizer row with the switch `Sliders | Points`, showing `mode`: the
/// switch's line, then as [`equalizer_row_height`] with the sliders or the graph.
pub fn switched_equalizer_row_height(mode: EqMode, cells: usize, width: f32) -> f32 {
    BALANCE_ROW_HEIGHT + ROW_PART_GAP + equalizer_row_height(cells, width) - EQ_SLIDERS_HEIGHT
        + mode.body_height()
}

/// The height an app's equalizer row adds to the list of rows in `layout` for a mixer
/// `width` points wide (the row and the gap above it) while it shows `mode` and the user has
/// this many `presets`; `None`: no row.
pub fn app_equalizer_row_space(
    mode: Option<EqMode>,
    presets: usize,
    layout: RowLayout,
    width: f32,
) -> f32 {
    mode.map_or(0.0, |mode| {
        switched_equalizer_row_height(mode, app_eq_cells(presets), width) + row_gap(layout)
    })
}

/// The height the master's equalizer row adds under the speakers row for a mixer `width`
/// points wide (the row and the gap below it) while it shows `mode` and the user has this many
/// `presets`; `None`: no row.
pub fn master_equalizer_row_space(mode: Option<EqMode>, presets: usize, width: f32) -> f32 {
    mode.map_or(0.0, |mode| {
        switched_equalizer_row_height(mode, master_eq_cells(presets), width) + tokens::GAP
    })
}

/// Height of a band's value text above its slider and of its frequency under it.
pub const EQ_LABEL_HEIGHT: f32 = 16.0;
/// Height of a band slider's track.
///
/// Decision record: `docs/adr/0034-audio-mixer-layout.md`.
pub const EQ_TRACK_HEIGHT: f32 = 96.0;
const _: () = assert!(EQ_TRACK_HEIGHT >= 96.0);
/// Room above and below a band's track: the thumb and its hover ring overhang the track's ends.
pub const EQ_THUMB_ROOM: f32 = 12.0;
/// Width of a band's value text box, enough for "−12".
pub const EQ_VALUE_WIDTH: f32 = 28.0;
/// Height of the equalizer row's band sliders: values, tracks with their thumbs' room, frequencies.
pub const EQ_SLIDERS_HEIGHT: f32 = 2.0 * EQ_LABEL_HEIGHT + EQ_TRACK_HEIGHT + 2.0 * EQ_THUMB_ROOM;

/// A band's frequency under its slider: "31", "500", "1k", "16k".
pub fn band_label(hz: f32) -> String {
    match whole_band(hz) {
        (khz, true) => format!("{khz}k"),
        (hz, false) => hz.to_string(),
    }
}

/// A band slider's accessibility label: "31 Hz", "1 kHz", "16 kHz".
pub fn band_accessibility_label(hz: f32) -> String {
    band_accessibility_label_in(&i18n::locale(), hz)
}

/// [`band_accessibility_label`] in `locale`.
fn band_accessibility_label_in(locale: &str, hz: f32) -> String {
    let (value, key) = match whole_band(hz) {
        (khz, true) => (khz, key!("audio.equalizer.khz")),
        (hz, false) => (hz, key!("audio.equalizer.hz")),
    };
    i18n::text_in(locale, key, &[("value", &value)])
}

/// `hz` in whole hertz (`false`), or from 1000 Hz on in whole kilohertz (`true`).
fn whole_band(hz: f32) -> (u32, bool) {
    // `as` truncates, so 31.25 and 62.5 Hz read as the usual "31" and "62".
    if hz >= 1000.0 {
        ((hz / 1000.0) as u32, true)
    } else {
        (hz as u32, false)
    }
}

/// A band's gain as text above its slider and beside the graph: "+3", "0", "−2".
pub fn band_value_text(db: i8) -> String {
    signed(f64::from(db), WHOLE)
}

/// The gain for a dragged band slider value, whole dB within ±[`MAX_BAND_DB`].
pub fn band_from_slider(value: f32) -> i8 {
    let max = MAX_BAND_DB as i8;
    (value.round() as i8).clamp(-max, max)
}

/// The value each band slider takes from the model's `bands`: `None` for the band the user
/// drags (`dragged`), which keeps the pointer's value until it lets go.
pub fn band_slider_values(bands: [i8; BANDS], dragged: Option<usize>) -> [Option<i8>; BANDS] {
    std::array::from_fn(|band| (dragged != Some(band)).then_some(bands[band]))
}

/// The balance as text: "Centre", "L 30", "R 100".
pub fn balance_label(balance: i32) -> String {
    match balance.clamp(-MAX_BALANCE, MAX_BALANCE) {
        0 => t!("audio.balance.centre"),
        left if left < 0 => t!("audio.balance.left", amount = -left),
        right => t!("audio.balance.right", amount = right),
    }
}

/// The tooltip of a row's balance button: "Balance: Centre", "Balance: L 30".
pub fn row_balance_tooltip(balance: i32) -> String {
    t!("audio.row.balance", balance = balance_label(balance))
}

/// The balance for a dragged slider value (-100..=100), whole and snapped to the centre.
pub fn balance_from_slider(value: f32) -> i32 {
    snap_balance(value.round() as i32)
}

/// Which parts of the master rows (the speakers and the microphone above the apps) show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MasterRows {
    pub speakers: bool,
    pub input_picker: bool,
    pub mic: bool,
    /// Both rows keep a meter slot of the same width, so their sliders line up.
    pub meter_slot: bool,
    pub speakers_meter: bool,
    /// The button that turns the microphone's level on or off.
    pub listen_button: bool,
    pub mic_meter: bool,
}

impl MasterRows {
    /// Any device row shows, so the header offers to open and close them.
    pub fn any(self) -> bool {
        self.speakers || self.input_picker || self.mic
    }

    /// These rows while the device controls are `open`; closed, none (nothing is measured).
    pub fn when_open(self, open: bool) -> MasterRows {
        if open { self } else { MasterRows::default() }
    }

    /// The rows that stay rows above the strips: none. The speakers and the microphone are
    /// strips, the input picker shares the header with the output picker.
    pub fn above_strips(self) -> MasterRows {
        MasterRows {
            speakers: false,
            input_picker: false,
            mic: false,
            ..self
        }
    }
}

/// The icon and tooltip of the header's button that opens (`open`: closes) the device rows.
pub fn device_controls_toggle(open: bool) -> (Lucide, String) {
    if open {
        (Lucide::ChevronUp, t!("audio.device_controls.hide"))
    } else {
        (Lucide::ChevronDown, t!("audio.device_controls.show"))
    }
}

/// The master rows for this OS (`capabilities`), the devices present (a default output, a default
/// input, any input to choose) and the user's `listening` choice. Nothing here records: only
/// [`MasterRows::mic_meter`] (and the service, by the same choice) does.
pub fn master_rows(
    capabilities: &toolcrab_platform::Capabilities,
    has_output: bool,
    has_input: bool,
    has_inputs: bool,
    listening: bool,
) -> MasterRows {
    use toolcrab_platform::Capability;
    let output_level = has_output && capabilities.offers(Some(Capability::OutputLevel));
    let input_level = has_input && capabilities.offers(Some(Capability::InputLevel));
    MasterRows {
        speakers: has_output,
        input_picker: has_inputs && capabilities.offers(Some(Capability::InputChoice)),
        mic: has_input,
        meter_slot: output_level || input_level,
        speakers_meter: output_level,
        listen_button: input_level,
        mic_meter: input_level && listening,
    }
}

/// One master row (or the input picker) is one control high.
pub const MASTER_ROW_HEIGHT: f32 = tokens::ICON_BUTTON;

/// The height the master rows add above the apps (each with the gap below it).
pub fn master_rows_space(rows: MasterRows) -> f32 {
    let shown = [rows.speakers, rows.input_picker, rows.mic]
        .into_iter()
        .filter(|&shown| shown)
        .count();
    shown as f32 * (MASTER_ROW_HEIGHT + tokens::GAP)
}

/// Whether the microphone notice shows under the mic row: its meter is wanted (`rows`) and the
/// level could not start because access to the microphone is off (`error`, from the service).
/// A prompt still waiting for its answer shows none.
pub fn mic_access_notice(rows: MasterRows, error: Option<&TapError>) -> bool {
    rows.mic_meter && error == Some(&TapError::NoMicrophoneAccess)
}

/// The height the microphone notice adds (with the gap below it) while it is shown.
pub fn mic_notice_space(shown: bool) -> f32 {
    if shown {
        tokens::NOTICE_HEIGHT + tokens::GAP
    } else {
        0.0
    }
}

/// The tooltip of the listening button while the level is `on` or off.
pub fn listen_tooltip(on: bool) -> String {
    if on {
        t!("audio.master.stop_listening")
    } else {
        t!("audio.master.listen")
    }
}

pub fn input_tooltip(current: &CurrentDevice) -> String {
    match current {
        CurrentDevice::Listed(device) => t!("audio.input.tooltip", name = device.name),
        CurrentDevice::None => t!("audio.input.none_tooltip"),
        CurrentDevice::Unread => t!("audio.input.unread_tooltip"),
    }
}

/// The input picker's label.
pub fn input_name(current: &CurrentDevice) -> String {
    match current {
        CurrentDevice::Listed(device) => device.name.clone(),
        CurrentDevice::None => t!("audio.input.none"),
        CurrentDevice::Unread => t!("audio.input.unread"),
    }
}

/// The layout a mixer shown in `presentation` uses when `chosen` is set: the popover is too
/// narrow for strips, so it always shows rows.
pub fn shown_layout(chosen: MixerLayout, presentation: Presentation) -> MixerLayout {
    match presentation {
        Presentation::Popover => MixerLayout::Rows,
        Presentation::Island | Presentation::Window | Presentation::Centre => chosen,
    }
}

/// An app volume as the decibels of its gain ([`gain_of_percent`]), whole and with a real minus
/// sign: "0 dB", "−6 dB", "+4 dB"; "−∞ dB" at 0 %.
pub fn db_text(volume: u16) -> String {
    let gain = f64::from(gain_of_percent(f32::from(volume)));
    if gain <= 0.0 {
        return silent_db();
    }
    whole_db(20.0 * gain.log10())
}

/// The steps per dB of whole decibels.
const WHOLE: f64 = 1.0;

/// `db` in whole decibels: "0 dB", "−6 dB", "+4 dB".
fn whole_db(db: f64) -> String {
    signed_db_in(&i18n::locale(), db, WHOLE)
}

/// The decibels of silence: "−∞ dB".
fn silent_db() -> String {
    t!("audio.equalizer.db", value = "−∞")
}

/// `db` rounded to `1 / steps_per_db` with its sign and the unit of `locale`: "+4.5 dB",
/// "0 dB", "−6 дБ".
pub fn signed_db_in(locale: &str, db: f64, steps_per_db: f64) -> String {
    let value = signed(db, steps_per_db);
    i18n::text_in(locale, key!("audio.equalizer.db"), &[("value", &value)])
}

/// `db` rounded to `1 / steps_per_db` (half away from zero), with "+" or a real minus sign:
/// "+4.5", "0", "−6".
fn signed(db: f64, steps_per_db: f64) -> String {
    let db = (db * steps_per_db).round() / steps_per_db;
    let sign = match db {
        db if db > 0.0 => "+",
        db if db < 0.0 => "−",
        _ => "",
    };
    format!("{sign}{}", db.abs())
}

/// The dB after an app's percent: "(−12 dB)".
pub fn db_note(volume: u16) -> String {
    format!("({})", db_text(volume))
}

/// The dB after a device's `percent`, as [`db_note`] writes it: `db` is what the device reports
/// (`None`, NaN or +∞: nothing shown); "(−∞ dB)" at 0 %, whatever floor the device reports.
pub fn device_db_note(percent: u16, db: Option<f32>) -> Option<String> {
    let db = db.filter(|db| !db.is_nan() && *db != f32::INFINITY)?;
    if percent == 0 || db == f32::NEG_INFINITY {
        return Some(format!("({})", silent_db()));
    }
    Some(format!("({})", whole_db(f64::from(db))))
}

/// The key of the speakers' strip; an app's strip has its row key, which never starts with `@`.
pub const SPEAKERS_STRIP: &str = "@speakers";

/// The strip selection after a click on strip `key`'s select button or name: a click on the
/// selected strip clears it.
pub fn toggle_strip(selected: Option<&str>, key: &str) -> Option<String> {
    (selected != Some(key)).then(|| key.to_string())
}

/// The stored selection as shown among the selectable strips `keys`: a strip that is not there
/// (its app is gone, or not listed yet) shows none selected and stays stored.
pub fn shown_strip<'a>(stored: Option<&'a str>, keys: &[String]) -> Option<&'a str> {
    stored.filter(|stored| keys.iter().any(|key| key == stored))
}

/// The strips that can be selected, left to right: the speakers (when their strip shows) and the
/// apps in `order`, except those of `apps` that cannot be controlled.
pub fn selectable_strips(speakers: bool, order: &[String], apps: &[AudioApp]) -> Vec<String> {
    let uncontrollable = |key: &String| {
        apps.iter()
            .any(|app| !app.controllable && row_key(app) == *key)
    };
    speakers
        .then(|| SPEAKERS_STRIP.to_string())
        .into_iter()
        .chain(order.iter().filter(|key| !uncontrollable(key)).cloned())
        .collect()
}

/// A change of the strip selection: the arrow keys (`Step`), a click on a strip's name or select
/// button (`Toggle`), or the alt-shift keys moving the selected strip (`Move`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StripChange {
    Step(isize),
    Toggle(String),
    Move(isize),
}

/// Whether `change` may happen now: never while a pointer is `held` on a mixer control, as all
/// strips share the panel's sliders and the running drag would write into the new strip.
pub fn strip_change_allowed(held: bool, change: &StripChange) -> bool {
    match change {
        StripChange::Step(_) | StripChange::Toggle(_) | StripChange::Move(_) => !held,
    }
}

/// The volumes an app strip marks beside its fader, top to bottom: +6, +4, 0 (bold), −6, −12,
/// −20 and −40 dB.
pub const FADER_TICKS: [u16; 7] = [200, 150, 100, 71, 50, 32, 10];
/// The tick drawn bolder: 0 dB.
pub const FADER_TICK_BOLD: u16 = 100;

/// Where `volume` sits on a fader of 0–`max` %, as a share of its track from the bottom
/// (`None`: above the top, or no range).
pub fn fader_fraction(volume: u16, max: u16) -> Option<f32> {
    (max > 0 && volume <= max).then(|| f32::from(volume) / f32::from(max))
}

/// The fader's ticks for a 0–`max` % track: each share from the bottom and whether it is bold.
pub fn fader_ticks(max: u16) -> Vec<(f32, bool)> {
    FADER_TICKS
        .into_iter()
        .filter_map(|volume| {
            fader_fraction(volume, max).map(|fraction| (fraction, volume == FADER_TICK_BOLD))
        })
        .collect()
}

/// A strip's width, the padding inside its frame and the frame: 1 pt, 2 pt when selected (the
/// padding takes the difference, so the content does not move).
pub const STRIP_WIDTH: f32 = 72.0;
pub const STRIP_PADDING: f32 = 4.0;
pub const STRIP_FRAME: f32 = 2.0;
/// The space between two strips and between the parts of one.
pub const STRIP_GAP: f32 = 4.0;
/// The fader's track and the room above and below it for the thumb.
pub const FADER_TRACK_HEIGHT: f32 = 120.0;
pub const FADER_THUMB_ROOM: f32 = 12.0;
/// The fader with its thumb room; the meter and the ticks are as high.
pub const FADER_HEIGHT: f32 = FADER_TRACK_HEIGHT + 2.0 * FADER_THUMB_ROOM;
/// The vertical level meter beside the fader.
pub const STRIP_METER_WIDTH: f32 = 6.0;
/// A tick beside the fader, and the bold one at 0 dB.
pub const TICK_LENGTH: f32 = 6.0;
pub const BOLD_TICK_LENGTH: f32 = 9.0;
/// One line of the value under the fader (the percent, then the dB).
pub const STRIP_VALUE_LINE: f32 = 14.0;
/// One strip: the name line, the fader, the two value lines and the button line, with the
/// gaps, the padding and the frame.
pub const STRIP_HEIGHT: f32 = tokens::ICON_BUTTON
    + FADER_HEIGHT
    + 2.0 * STRIP_VALUE_LINE
    + tokens::ICON_BUTTON
    + 3.0 * STRIP_GAP
    + 2.0 * (STRIP_PADDING + STRIP_FRAME);

/// A strip whose button line is asked for: an app's (`controllable`: it can be selected), the
/// speakers' or the microphone's (`listen`: it offers the listening button).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripKind {
    App { controllable: bool },
    Speakers,
    Mic { listen: bool },
}

/// An icon button in a strip's button line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripButton {
    Mute,
    Select,
    Listen,
}

/// A strip's button line, left to right: mute, then select (listen on the microphone's); an app
/// that cannot be controlled has no select button.
pub fn strip_buttons(kind: StripKind) -> &'static [StripButton] {
    use StripButton::*;
    match kind {
        StripKind::App { controllable: true } | StripKind::Speakers => &[Mute, Select],
        StripKind::Mic { listen: true } => &[Mute, Listen],
        StripKind::App {
            controllable: false,
        }
        | StripKind::Mic { listen: false } => &[Mute],
    }
}

/// What decides the panel under the strips: whose strip is selected and which of its optional
/// controls are offered there; an equalizer by the mode it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelSubject {
    /// The speakers: the device balance (the device has one) and the master equalizer, or the
    /// line that says it is off (`master_off`).
    Speakers {
        balance: bool,
        equalizer: Option<EqMode>,
        master_off: bool,
    },
    /// An app: play / pause, its output device, its balance and its equalizer.
    App {
        playback: bool,
        output: bool,
        balance: bool,
        equalizer: Option<EqMode>,
    },
}

/// The panel subject of `app` whose row has `slots` and whose equalizer shows in the mode
/// `equalizer`; the same checks as its row.
pub fn app_panel_subject(
    app: &AudioApp,
    slots: RowSlots,
    equalizer: Option<EqMode>,
) -> PanelSubject {
    PanelSubject::App {
        playback: slots.playback && app.playback.is_some(),
        output: app_output_offered(app, slots.device),
        balance: row_balance_button(app, false).is_some(),
        equalizer,
    }
}

/// `app`'s output device can be chosen where per-app output is offered (`routable`).
pub fn app_output_offered(app: &AudioApp, routable: bool) -> bool {
    routable && app.controllable && app.app_id.is_some()
}

/// One line of the panel under the strips, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelLine {
    /// The strip's icon and full name.
    Title,
    /// "Reset to 100 %", then play / pause and the output device where offered.
    AppButtons {
        playback: bool,
        output: bool,
    },
    /// The system output picker.
    OutputPicker,
    Balance,
    /// An equalizer block in this mode with this many cells ([`app_eq_cells`] or
    /// [`master_eq_cells`]).
    Equalizer(EqMode, usize),
    /// The master equalizer is off, with a button to its setting
    /// ([`super::processing::Line::MasterOff`]).
    MasterOff,
}

/// The panel's lines for `subject` (`None`: no strip shows selected, no panel): the title, the
/// line always there, then the balance and the equalizer where offered, or the line that the
/// master is off. `presets`: how many the user has.
pub fn strip_panel(subject: Option<PanelSubject>, presets: usize) -> Vec<PanelLine> {
    let Some(subject) = subject else {
        return Vec::new();
    };
    let (always, balance, shown, off) = match subject {
        PanelSubject::Speakers {
            balance,
            equalizer,
            master_off,
        } => (
            PanelLine::OutputPicker,
            balance,
            equalizer.map(|mode| (mode, master_eq_cells(presets))),
            master_off,
        ),
        PanelSubject::App {
            playback,
            output,
            balance,
            equalizer,
        } => (
            PanelLine::AppButtons { playback, output },
            balance,
            equalizer.map(|mode| (mode, app_eq_cells(presets))),
            false,
        ),
    };
    [
        Some(PanelLine::Title),
        Some(always),
        balance.then_some(PanelLine::Balance),
        shown.map(|(mode, cells)| PanelLine::Equalizer(mode, cells)),
        off.then_some(PanelLine::MasterOff),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The space above the panel's first line (under its top line) and between its lines.
pub const PANEL_GAP: f32 = tokens::GAP;
/// The panel's content is never wider than this; a wider section leaves room on the right.
pub const PANEL_MAX_WIDTH: f32 = 720.0;

/// The width of the panel's content in a section `width` points wide.
pub fn panel_content_width(width: f32) -> f32 {
    width.min(PANEL_MAX_WIDTH)
}

/// A panel line's own height in a mixer `width` points wide.
pub fn panel_line_height(line: PanelLine, width: f32) -> f32 {
    match line {
        PanelLine::Title | PanelLine::AppButtons { .. } | PanelLine::OutputPicker => {
            tokens::ICON_BUTTON
        }
        PanelLine::Balance => BALANCE_ROW_HEIGHT,
        PanelLine::Equalizer(mode, cells) => switched_equalizer_row_height(mode, cells, width),
        PanelLine::MasterOff => LINE_HEIGHT,
    }
}

/// The height the panel with `lines` adds under the strips in a mixer `width` points wide: the gap
/// above it, its top line, and its lines ([`panel_content_width`] wide) with [`PANEL_GAP`] above
/// each; none without lines.
pub fn strip_panel_space(lines: &[PanelLine], width: f32) -> f32 {
    if lines.is_empty() {
        return 0.0;
    }
    let width = panel_content_width(width);
    let content: f32 = lines
        .iter()
        .map(|line| panel_line_height(*line, width))
        .sum();
    tokens::GAP + tokens::DIVIDER + lines.len() as f32 * PANEL_GAP + content
}

/// Whose equalizer the band sliders serve: in `strips` the shown selected strip's
/// (`shown_strip`), else the open extra row's (`open`, which strips ignore).
pub fn eq_target(
    strips: bool,
    shown_strip: Option<&str>,
    open: Option<&ExtraRow>,
) -> Option<EqTarget> {
    if strips {
        shown_strip.map(EqTarget::of_strip)
    } else {
        open?.equalizer()
    }
}

/// Height of the strips layout `width` points wide: the header (both pickers and the sort
/// button on one line), the microphone notice and the permission notice when shown, the strips
/// and the panel with `panel` lines.
pub fn strips_height(notice: bool, mic_notice: bool, panel: &[PanelLine], width: f32) -> f32 {
    let notice = if notice {
        tokens::NOTICE_HEIGHT + tokens::GAP
    } else {
        0.0
    };
    HEADER_HEIGHT
        + mic_notice_space(mic_notice)
        + notice
        + STRIP_HEIGHT
        + strip_panel_space(panel, width)
}

/// Whether selecting a strip scrolls the page down to its panel: only with the setting `on`
/// (`[audio] strip_scroll_to_panel`) and a strip `shown` as selected afterwards.
pub fn scrolls_to_panel(on: bool, shown: bool) -> bool {
    on && shown
}

/// How long the page glides to a strip's panel.
pub const PANEL_GLIDE: Duration = Duration::from_millis(250);

/// Ease-out cubic: fast at first, slowing to a stop; `t` is the share of the time gone,
/// clamped to 0–1.
pub fn ease_out(t: f32) -> f32 {
    let t = if t.is_nan() { 1.0 } else { t.clamp(0.0, 1.0) };
    1.0 - (1.0 - t).powi(3)
}

/// A scroll gliding from one distance (points scrolled down) to another over [`PANEL_GLIDE`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glide {
    pub from: f32,
    pub to: f32,
    pub start: Instant,
}

impl Glide {
    /// The distance scrolled at `now`.
    pub fn at(&self, now: Instant) -> f32 {
        let gone = now.saturating_duration_since(self.start).as_secs_f32();
        self.from + (self.to - self.from) * ease_out(gone / PANEL_GLIDE.as_secs_f32())
    }

    /// True once [`PANEL_GLIDE`] has passed since the start.
    pub fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= PANEL_GLIDE
    }
}

/// The distance to scroll the page to so the panel shows, moving as little as it can: the
/// panel's top when the panel is above the view or taller than it, its bottom at the view's
/// bottom when it is below; within 0–`max`. `panel_top` is measured from the page's top.
pub fn panel_scroll_target(
    scrolled: f32,
    panel_top: f32,
    panel_height: f32,
    view_height: f32,
    max: f32,
) -> f32 {
    let target = if panel_top < scrolled || panel_height > view_height {
        panel_top
    } else if panel_top + panel_height > scrolled + view_height {
        panel_top + panel_height - view_height
    } else {
        scrolled
    };
    target.clamp(0.0, max.max(0.0))
}

/// How wide the band at each end of the strips is where a dragged strip scrolls them.
pub const DRAG_EDGE: f32 = 40.0;
/// The fastest the strips scroll under a dragged strip, in points per frame.
pub const DRAG_EDGE_SPEED: f32 = 12.0;

/// The sideways scroll per frame while a strip is dragged with the pointer `x` points from
/// the left of strips `width` wide: negative (towards the start) in the left band, positive
/// in the right one, faster nearer the edge and full speed past it; 0 between the bands.
pub fn drag_edge_speed(x: f32, width: f32) -> f32 {
    if width <= 0.0 || x.is_nan() {
        return 0.0;
    }
    let band = DRAG_EDGE.min(width / 2.0);
    let depth = |inside: f32| ((band - inside) / band).clamp(0.0, 1.0) * DRAG_EDGE_SPEED;
    if x < band {
        -depth(x)
    } else if x > width - band {
        depth(width - x)
    } else {
        0.0
    }
}

/// The strips' scroll distance after one frame at `speed`, within 0–`max`.
pub fn edge_scrolled(scrolled: f32, speed: f32, max: f32) -> f32 {
    (scrolled + speed).clamp(0.0, max.max(0.0))
}

/// The tooltip of a strip's select button while it is `selected` or not, with a line for each of
/// `changes` ([`app_panel_changes`] or [`speakers_panel_changes`]).
pub fn strip_select_tooltip(selected: bool, changes: &[String]) -> String {
    let click = if selected {
        t!("audio.strip.deselect")
    } else {
        t!("audio.strip.select")
    };
    changes.iter().fold(click, |tooltip, words| {
        changed_tooltip(tooltip, true, words.clone())
    })
}

/// What `app`'s strip panel sets that changes its sound now, in the panel's order and in the words of
/// its row's buttons: its own device, its balance, and its equalizer while the sound passes
/// through one (`equalized`). Not the volume, which the strip itself sets.
pub fn app_panel_changes(app: &AudioApp, equalized: bool, presets: &Presets) -> Vec<String> {
    [
        output_heard(app).then(|| app_device_tooltip(app.output.as_ref())),
        balance_heard(app).then(|| row_balance_tooltip(app.balance)),
        equalized.then(|| row_equalizer_tooltip(app, presets)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// [`app_panel_changes`] for the speakers: the device's `balance` (`None`: it has none) and the
/// master equalizer's `choice` while it plays (`equalized`).
pub fn speakers_panel_changes(
    balance: Option<i32>,
    choice: EqChoice,
    equalized: bool,
    presets: &Presets,
) -> Vec<String> {
    [
        balance
            .filter(|balance| balance_changed(*balance))
            .map(row_balance_tooltip),
        equalized.then(|| master_equalizer_tooltip(choice, presets)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// A button's `tooltip`, with `words` as a second line while what it sets changes the sound
/// (`changed`).
pub fn changed_tooltip(tooltip: String, changed: bool, words: String) -> String {
    if changed {
        format!("{tooltip}\n{words}")
    } else {
        tooltip
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use toolcrab_platform::equalizer::BAND_HZ;
    use toolcrab_platform::sizes::{LINUX_PANEL_WIDTH, MACOS_PANEL_WIDTH, PANEL_WIDTHS};

    const SLIDERS: Option<EqMode> = Some(EqMode::Sliders);

    const NO_SLOTS: RowSlots = RowSlots {
        equalizer: false,
        device: false,
        playback: false,
    };
    const ALL_SLOTS: RowSlots = RowSlots {
        equalizer: true,
        device: true,
        playback: true,
    };
    const NO_PLAYBACK: RowSlots = RowSlots {
        playback: false,
        ..ALL_SLOTS
    };

    /// The narrowest mixer whose button line holds the whole meter and the buttons of `slots`.
    pub(crate) fn min_narrow_width(slots: RowSlots) -> f32 {
        2.0 * ROW_PADDING + METER_WIDTH + METER_BUTTONS_GAP + slots.width()
    }

    /// The popover's content width when the popover is `panel` wide.
    fn popover(panel: f32) -> f32 {
        panel - 2.0 * tokens::PANEL_PADDING
    }

    fn device(uid: &str, name: &str) -> toolcrab_platform::OutputDevice {
        toolcrab_platform::OutputDevice {
            uid: uid.into(),
            name: name.into(),
            transport: toolcrab_platform::Transport::Usb,
        }
    }

    #[test]
    fn device_menus_check_the_choice_and_show_a_missing_device() {
        let devices = [device("a", "Speakers"), device("b", "Desk")];
        let lines = app_device_menu(&devices, None);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].checked && lines[0].uid.is_none(), "System default");
        let chosen = crate::service::AppOutput {
            uid: "b".into(),
            name: "Desk".into(),
            connected: true,
        };
        let lines = app_device_menu(&devices, Some(&chosen));
        assert!(!lines[0].checked && lines[2].checked);
        let gone = crate::service::AppOutput {
            uid: "c".into(),
            name: "Old".into(),
            connected: false,
        };
        let lines = app_device_menu(&devices, Some(&gone));
        assert_eq!(lines.len(), 4);
        assert_eq!(
            (lines[3].label.as_str(), lines[3].checked, lines[3].enabled),
            ("Old (not connected)", true, false)
        );
        assert!(app_device_tooltip(Some(&gone)).contains("not connected"));
        assert_eq!(app_device_tooltip(Some(&chosen)), "Plays on Desk");
        let system = default_device_menu(&devices, Some("a"));
        assert_eq!(system.iter().filter(|line| line.checked).count(), 1);
        assert!(default_device_menu(&[], None).is_empty());
        assert_eq!(
            transport_icon(toolcrab_platform::Transport::Headphones),
            toolcrab_ui::Lucide::Headphones
        );
    }

    fn list(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn the_manual_order_wins_and_new_apps_follow_in_the_automatic_order() {
        let automatic = list(&["music", "browser", "chat"]);
        assert_eq!(
            with_manual_order(&[], &automatic),
            automatic,
            "no manual order yet"
        );
        assert_eq!(
            with_manual_order(&list(&["chat", "music"]), &automatic),
            list(&["chat", "music", "browser"])
        );
        assert_eq!(
            with_manual_order(&list(&["gone", "browser", "browser"]), &automatic),
            list(&["browser", "music", "chat"]),
            "vanished and repeated keys do not show"
        );
        assert!(with_manual_order(&list(&["a"]), &[]).is_empty());
    }

    #[test]
    fn the_saved_order_keeps_vanished_apps_and_skips_rows_without_a_bundle_id() {
        assert_eq!(
            saved_order(
                &list(&["chat", "pid:42", "music"]),
                &list(&["gone", "music"])
            ),
            list(&["chat", "music", "gone"])
        );
        assert!(saved_order(&[], &[]).is_empty());
    }

    fn app(name: &str, bundle_id: Option<&str>) -> AudioApp {
        AudioApp {
            name: name.into(),
            app_id: bundle_id.map(toolcrab_platform::AppId::parse),
            pid: toolcrab_platform::Pid(100),
            playing: false,
            audible: None,
            volume: 100,
            muted: false,
            balance: 0,
            equalizer: EqChoice::default(),
            equalizer_own: None,
            equalizer_bands: [0; toolcrab_platform::equalizer::BANDS],
            equalizer_points: EqPoints::default(),
            controllable: true,
            denial: None,
            reason: None,
            tap_error: None,
            boost_problem: None,
            has_owner: true,
            master_left_out: false,
            output: None,
            playback: None,
        }
    }

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn row_key_is_the_bundle_id_or_the_pid() {
        assert_eq!(
            row_key(&app("Music", Some("com.apple.Music"))),
            "com.apple.Music"
        );
        let mut no_bundle = app("Tool", None);
        no_bundle.pid = toolcrab_platform::Pid(42);
        assert_eq!(row_key(&no_bundle), "pid:42");
        assert_eq!(
            row_key(&app("Files", Some("desktop:org.gnome.Nautilus"))),
            "desktop:org.gnome.Nautilus",
            "another kind keeps its prefix, so it never meets a bundle id"
        );
    }

    #[test]
    fn only_apps_with_an_owner_are_listed() {
        let mut daemon = app("coreaudiod", Some("com.apple.audio.coreaudiod"));
        daemon.has_owner = false;
        let music = app("Music", Some("com.apple.Music"));
        assert_eq!(
            mixer_order(&[daemon, music], None),
            keys(&["com.apple.Music"])
        );
    }

    #[test]
    fn first_order_is_changed_then_open_stream_then_name_ignoring_case() {
        let mut stream_z = app("zoom-like", Some("z.stream"));
        stream_z.playing = true;
        let mut stream_c = app("chrome", Some("c.stream"));
        stream_c.playing = true;
        let mut quiet = app("Quiet", Some("q.changed"));
        quiet.volume = 40;
        let mut muted = app("muted", Some("m.muted"));
        muted.muted = true;
        let mut loud_and_playing = app("Boost", Some("b.changed"));
        loud_and_playing.volume = 150;
        loud_and_playing.playing = true;
        let plain_b = app("beta", Some("b.plain"));
        let plain_a = app("Alpha", Some("a.plain"));
        let apps = [
            plain_b,
            stream_z,
            plain_a,
            quiet,
            muted,
            stream_c,
            loud_and_playing,
        ];
        assert_eq!(
            mixer_order(&apps, None),
            keys(&[
                "b.changed",
                "m.muted",
                "q.changed",
                "c.stream",
                "z.stream",
                "a.plain",
                "b.plain"
            ])
        );
    }

    #[test]
    fn a_followed_master_leaves_an_app_at_its_defaults_unchanged() {
        let rock = EqChoice::from(EqPreset::Rock);
        let plays = |app: &mut AudioApp, own| {
            app.equalizer = rock;
            app.equalizer_own = own;
            app.equalizer_bands = [4, 3, 0, 0, 0, 0, 0, 2, 3, 4];
        };
        let mut follows = app("Alpha", Some("follows"));
        plays(&mut follows, None);
        let mut points = app("Beta", Some("follows.points"));
        points.equalizer = EqChoice::Points;
        points.equalizer_points = crate::service::points::tests::points(&[(1000.0, 3.0)]);
        let mut own_flat = app("Chat", Some("own.flat"));
        own_flat.equalizer_own = Some(EqPreset::Flat.into());
        let mut own = app("Zoom", Some("own"));
        plays(&mut own, Some(rock));
        let mut own_points = points.clone();
        own_points.name = "Zulu".into();
        own_points.app_id = Some(toolcrab_platform::AppId::parse("own.points"));
        own_points.equalizer_own = Some(EqChoice::Points);
        let mut quieter = follows.clone();
        quieter.name = "Yard".into();
        quieter.app_id = Some(toolcrab_platform::AppId::parse("follows.quieter"));
        quieter.volume = 99;

        for (app, changed) in [
            (&follows, false),
            (&points, false),
            (&own_flat, false),
            (&own, true),
            (&own_points, true),
            (&quieter, true),
        ] {
            assert_eq!(is_changed(app), changed, "{:?}", app.app_id);
            assert_eq!(active_group(false, app), if changed { 1 } else { 2 });
        }
        assert_eq!(
            mixer_order(&[follows, points, own_flat, own, own_points, quieter], None),
            keys(&[
                "follows.quieter",
                "own",
                "own.points",
                "follows",
                "follows.points",
                "own.flat"
            ])
        );
    }

    #[test]
    fn equal_names_are_ordered_by_key_so_the_order_is_stable() {
        let apps = [app("Same", Some("b.two")), app("Same", Some("a.one"))];
        assert_eq!(mixer_order(&apps, None), keys(&["a.one", "b.two"]));
        let swapped = [app("Same", Some("a.one")), app("Same", Some("b.two"))];
        assert_eq!(
            mixer_order(&swapped, None),
            keys(&["a.one", "b.two"]),
            "input order"
        );
    }

    #[test]
    fn a_shown_order_stays_through_level_stream_and_volume_changes() {
        let alpha = app("Alpha", Some("a"));
        let beta = app("Beta", Some("b"));
        let first = mixer_order(&[alpha.clone(), beta.clone()], None);
        assert_eq!(first, keys(&["a", "b"]));
        let mut changed = beta.clone();
        changed.playing = true;
        changed.audible = Some(true);
        changed.volume = 30;
        changed.muted = true;
        let mut quiet_alpha = alpha.clone();
        quiet_alpha.playing = false;
        assert_eq!(mixer_order(&[quiet_alpha, changed], Some(&first)), first);
    }

    #[test]
    fn new_apps_go_to_the_end_and_quit_apps_drop_out() {
        let previous = keys(&["gone", "b", "a"]);
        let mut playing_new = app("Aardvark", Some("new"));
        playing_new.playing = true;
        let apps = [app("Alpha", Some("a")), app("Beta", Some("b")), playing_new];
        assert_eq!(
            mixer_order(&apps, Some(&previous)),
            keys(&["b", "a", "new"])
        );
    }

    #[test]
    fn several_new_apps_are_appended_in_sorted_order() {
        let previous = keys(&["a"]);
        let mut changed = app("Zed", Some("z"));
        changed.volume = 50;
        let apps = [app("Alpha", Some("a")), app("Mid", Some("m")), changed];
        assert_eq!(mixer_order(&apps, Some(&previous)), keys(&["a", "z", "m"]));
    }

    #[test]
    fn the_next_popover_sorts_again() {
        let alpha = app("Alpha", Some("a"));
        let mut beta = app("Beta", Some("b"));
        beta.volume = 60;
        let shown = keys(&["a", "b"]);
        assert_eq!(
            mixer_order(&[alpha.clone(), beta.clone()], Some(&shown)),
            shown
        );
        assert_eq!(
            mixer_order(&[alpha, beta], None),
            keys(&["b", "a"]),
            "a new popover re-sorts"
        );
    }

    fn audible(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|key| key.to_string()).collect()
    }

    fn changed(name: &str, key: &str) -> AudioApp {
        let mut app = app(name, Some(key));
        app.volume = 50;
        app
    }

    #[test]
    fn active_first_groups_playing_then_changed_then_the_rest() {
        let apps = [
            app("beta", Some("b")),
            changed("Zed", "z"),
            app("Alpha", Some("a")),
            changed("Mid", "m"),
            app("Yak", Some("y")),
        ];
        let mut order = MixerOrder::default();
        let now = Instant::now();
        let shown = order.update(
            SortMode::ActiveFirst,
            &apps,
            &audible(&["y", "m"]),
            now,
            false,
        );
        assert_eq!(shown, keys(&["m", "y", "z", "a", "b"]));
        assert_eq!(active_group(true, &changed("x", "x")), 0);
        assert_eq!(active_group(false, &changed("x", "x")), 1);
        assert_eq!(active_group(false, &app("x", Some("x"))), 2);
    }

    #[test]
    fn a_silent_app_keeps_its_playing_group_for_five_seconds() {
        let apps = [app("Alpha", Some("a")), app("Beta", Some("b"))];
        let mut order = MixerOrder::default();
        let start = Instant::now();
        order.update(SortMode::ActiveFirst, &apps, &audible(&["b"]), start, false);
        let silent = audible(&[]);
        let at_hold = order.update(
            SortMode::ActiveFirst,
            &apps,
            &silent,
            start + AUDIBLE_HOLD,
            false,
        );
        assert_eq!(at_hold, keys(&["b", "a"]), "still playing at 5 s");
        let after = start + AUDIBLE_HOLD + Duration::from_millis(1);
        assert_eq!(
            order.update(SortMode::ActiveFirst, &apps, &silent, after, false),
            keys(&["a", "b"]),
            "back by name after 5 s"
        );
    }

    #[test]
    fn rows_do_not_move_while_a_control_is_held() {
        let apps = [app("Alpha", Some("a")), app("Beta", Some("b"))];
        let mut order = MixerOrder::default();
        let start = Instant::now();
        order.update(SortMode::ActiveFirst, &apps, &audible(&[]), start, false);
        let later = start + Duration::from_secs(10);
        let mut with_new = apps.to_vec();
        with_new.push(app("Aardvark", Some("new")));
        assert_eq!(
            order.update(
                SortMode::ActiveFirst,
                &with_new,
                &audible(&["b"]),
                later,
                true
            ),
            keys(&["a", "b", "new"]),
            "held: Beta stays, the new row goes to the end"
        );
        let released = later + Duration::from_millis(10);
        assert_eq!(
            order.update(
                SortMode::ActiveFirst,
                &with_new,
                &audible(&[]),
                released,
                false
            ),
            keys(&["b", "new", "a"]),
            "after release the groups apply"
        );
    }

    #[test]
    fn groups_change_at_most_once_per_second() {
        let apps = [
            app("Alpha", Some("a")),
            app("Beta", Some("b")),
            app("Cat", Some("c")),
        ];
        let mut order = MixerOrder::default();
        let start = Instant::now();
        order.update(SortMode::ActiveFirst, &apps, &audible(&[]), start, false);
        let first = start + Duration::from_secs(10);
        assert_eq!(
            order.update(SortMode::ActiveFirst, &apps, &audible(&["c"]), first, false),
            keys(&["c", "a", "b"])
        );
        let soon = first + REGROUP_EVERY - Duration::from_millis(1);
        assert_eq!(
            order.update(SortMode::ActiveFirst, &apps, &audible(&["b"]), soon, false),
            keys(&["c", "a", "b"]),
            "Beta must wait"
        );
        assert_eq!(
            order.update(
                SortMode::ActiveFirst,
                &apps,
                &audible(&[]),
                first + REGROUP_EVERY,
                false
            ),
            keys(&["b", "c", "a"]),
            "one second later Beta moves up"
        );
    }

    #[test]
    fn fixed_mode_is_todays_frozen_order() {
        let alpha = app("Alpha", Some("a"));
        let mut beta = app("Beta", Some("b"));
        let mut order = MixerOrder::default();
        let now = Instant::now();
        let first = order
            .update(
                SortMode::Fixed,
                &[alpha.clone(), beta.clone()],
                &audible(&["b"]),
                now,
                false,
            )
            .to_vec();
        assert_eq!(first, keys(&["a", "b"]), "audibility does not count");
        beta.volume = 10;
        let later = now + Duration::from_secs(20);
        assert_eq!(
            order.update(
                SortMode::Fixed,
                &[alpha, beta],
                &audible(&["b"]),
                later,
                false
            ),
            first
        );
    }

    #[test]
    fn switching_the_mode_sorts_once_at_once() {
        let alpha = app("Alpha", Some("a"));
        let beta = changed("Beta", "b");
        let apps = [alpha, beta];
        let mut order = MixerOrder::default();
        let now = Instant::now();
        order.update(SortMode::Fixed, &apps, &audible(&[]), now, false);
        assert_eq!(
            order.update(SortMode::ActiveFirst, &apps, &audible(&["a"]), now, true),
            keys(&["a", "b"]),
            "on: playing Alpha first, even with a control held"
        );
        assert_eq!(
            order.update(SortMode::Fixed, &apps, &audible(&["a"]), now, false),
            keys(&["b", "a"]),
            "off: today's sort (changed first), applied at once"
        );
        let later = now + Duration::from_secs(30);
        assert_eq!(
            order.update(SortMode::Fixed, &apps, &audible(&[]), later, false),
            keys(&["b", "a"]),
            "and fixed from then on"
        );
    }

    #[test]
    fn mute_all_button_for_on_off_no_control_and_one_that_was_not_read() {
        assert_eq!(
            mute_all_button(&ControlState::Absent, &DefaultDevice::Missing),
            ("No output".to_string(), false, true)
        );
        let speakers = DefaultDevice::Present("speakers".into());
        let mute_all_button = |mute: &ControlState<bool>| mute_all_button(mute, &speakers);
        assert_eq!(
            mute_all_button(&ControlState::Present(false)),
            ("Mute all sound".to_string(), false, false)
        );
        assert_eq!(
            mute_all_button(&ControlState::Present(true)),
            ("Unmute all sound".to_string(), true, false)
        );
        assert_eq!(
            mute_all_button(&ControlState::Absent),
            (
                "This output device has no mute control".to_string(),
                false,
                true
            )
        );
        assert_eq!(
            mute_all_button(&unread_mute()),
            (
                "Toolcrab could not read the mute control of this output device. The log says why."
                    .to_string(),
                false,
                true
            )
        );
    }

    fn unread_mute() -> ControlState<bool> {
        ControlState::Failed(TapError::Failed {
            step: "look up the device's mute control",
            status: -50,
        })
    }

    #[test]
    fn mic_button_for_on_off_no_control_and_one_that_was_not_read() {
        assert_eq!(
            mic_button(&ControlState::Absent, &DefaultDevice::Missing),
            ("No input".to_string(), false, true)
        );
        let mic = DefaultDevice::Present("mic".into());
        let mic_button = |mute: &ControlState<bool>| mic_button(mute, &mic);
        assert_eq!(
            mic_button(&ControlState::Present(false)),
            ("Mute the microphone".to_string(), false, false)
        );
        assert_eq!(
            mic_button(&ControlState::Present(true)),
            ("Unmute the microphone".to_string(), true, false)
        );
        assert_eq!(
            mic_button(&ControlState::Absent),
            (
                "This input device has no mute control".to_string(),
                false,
                true
            )
        );
        assert_eq!(
            mic_button(&unread_mute()),
            (
                "Toolcrab could not read the mute control of this input device. The log says why."
                    .to_string(),
                false,
                true
            )
        );
    }

    #[test]
    fn an_unread_mute_control_has_its_own_sentence_in_each_language() {
        use toolcrab_platform::os_words::{LINUX, MACOS, WINDOWS};
        let locales = i18n::available();
        assert_eq!(locales.len(), 12);
        for (unread, absent) in [
            ("unread_mute_control", "no_mute_control"),
            ("unread_mic_control", "no_mic_control"),
        ] {
            for locale in locales.iter().copied() {
                for os in [MACOS, LINUX, WINDOWS] {
                    let text = |locale, key: &str| {
                        i18n::text_for(locale, &os, &format!("audio.quick.{key}"), &[])
                    };
                    let sentence = text(locale, unread);
                    let at = format!("{locale} {unread}: {sentence}");
                    assert!(sentence.contains("Toolcrab"), "{at}");
                    assert!(!sentence.contains(&text(locale, absent)), "{at}");
                    assert!(!sentence.contains("%{"), "{at}");
                    assert!(!sentence.contains(|c: char| c.is_numeric()), "{at}");
                    assert_eq!(sentence == text("en", unread), locale == "en", "{at}");
                }
            }
        }
    }

    #[test]
    fn sort_tooltip_says_the_state() {
        assert_eq!(
            sort_tooltip(SortMode::ActiveFirst),
            "Playing apps first: on"
        );
        assert_eq!(sort_tooltip(SortMode::Fixed), "Playing apps first: off");
    }

    #[test]
    fn no_apps_give_no_rows() {
        assert!(mixer_order(&[], Some(&keys(&["a"]))).is_empty());
        assert!(mixer_order(&[], None).is_empty());
    }

    #[test]
    fn snap_pulls_values_within_three_points_to_100() {
        for value in [97.0, 98.4, 100.0, 102.6, 103.0] {
            assert_eq!(snap(value), 100, "{value}");
        }
        assert_eq!(snap(96.0), 96, "just outside below");
        assert_eq!(snap(104.0), 104, "just outside above");
        assert_eq!(snap(96.6), 100, "rounds to 97 first");
        assert_eq!(snap(103.6), 104, "rounds to 104 first");
    }

    #[test]
    fn snap_keeps_the_ends_and_clamps_out_of_range_values() {
        assert_eq!(snap(0.0), 0);
        assert_eq!(snap(200.0), 200);
        assert_eq!(snap(-5.0), 0);
        assert_eq!(snap(250.0), 200);
        assert_eq!(snap(f32::NAN), 100, "a broken value means no change");
        assert_eq!(snap(f32::INFINITY), 100);
    }

    #[test]
    fn step_moves_by_the_delta_and_stops_at_the_ends() {
        assert_eq!(step(100, STEP, MAX_VOLUME), 105);
        assert_eq!(step(100, -FINE_STEP, MAX_VOLUME), 99);
        assert_eq!(
            step(100, FINE_STEP, MAX_VOLUME),
            101,
            "keys do not snap back to 100"
        );
        assert_eq!(step(198, STEP, MAX_VOLUME), 200);
        assert_eq!(step(200, FINE_STEP, MAX_VOLUME), 200);
        assert_eq!(step(3, -STEP, MAX_VOLUME), 0);
        assert_eq!(step(0, -FINE_STEP, MAX_VOLUME), 0);
        assert_eq!(step(98, STEP, 100), 100, "the range without a boost");
        assert_eq!(step(100, FINE_STEP, 100), 100);
    }

    #[test]
    fn percent_text_and_boost_at_the_boundaries() {
        assert_eq!(percent_text(0), "0%");
        assert_eq!(percent_text(100), "100%");
        assert_eq!(percent_text(200), "200%");
        assert!(!is_boosted(100));
        assert!(is_boosted(101));
        assert!(!is_boosted(0));
    }

    #[test]
    fn reset_shows_only_when_something_differs_from_the_default() {
        let plain = app("A", Some("a"));
        assert!(!shows_reset(&plain));
        let mut quieter = plain.clone();
        quieter.volume = 99;
        assert!(shows_reset(&quieter));
        let mut louder = plain.clone();
        louder.volume = 101;
        assert!(shows_reset(&louder));
        let mut muted = plain;
        muted.muted = true;
        assert!(shows_reset(&muted), "muted at 100 %");
    }

    #[test]
    fn mute_tooltip_names_what_a_click_does() {
        assert_eq!(mute_tooltip(false), "Mute (M)");
        assert_eq!(mute_tooltip(true), "Unmute (M)");
    }

    #[test]
    fn only_a_refused_tap_means_a_missing_permission() {
        let mut refused = app("A", Some("a"));
        refused.tap_error = Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        });
        let mut gone = app("B", Some("b"));
        gone.tap_error = Some(TapError::ProcessesGone);
        let fine = app("C", Some("c"));
        assert!(permission_refused(&[fine.clone(), refused]));
        assert!(!permission_refused(&[fine, gone]));
        assert!(!permission_refused(&[]));
    }

    #[test]
    fn selection_moves_within_the_rows_without_wrapping() {
        let order = keys(&["a", "b", "c"]);
        assert_eq!(move_selection(&order, None, 1).as_deref(), Some("a"));
        assert_eq!(move_selection(&order, None, -1).as_deref(), Some("c"));
        assert_eq!(move_selection(&order, Some("a"), 1).as_deref(), Some("b"));
        assert_eq!(
            move_selection(&order, Some("a"), -1).as_deref(),
            Some("a"),
            "top stays"
        );
        assert_eq!(
            move_selection(&order, Some("c"), 1).as_deref(),
            Some("c"),
            "bottom stays"
        );
        assert_eq!(
            move_selection(&order, Some("gone"), 1).as_deref(),
            Some("a")
        );
        assert_eq!(move_selection(&[], Some("a"), 1), None);
    }

    #[test]
    fn on_screen_until_not_drawn_for_a_quarter_second() {
        assert!(on_screen(Duration::ZERO));
        assert!(on_screen(SHOWN_WITHIN - Duration::from_millis(1)));
        assert!(!on_screen(SHOWN_WITHIN), "hidden");
        assert!(!on_screen(Duration::from_secs(10)));
    }

    /// Each bar's heights over one loop at `level`, sampled every 10 ms.
    fn bar_samples(level: f32) -> Vec<[f32; 3]> {
        (0..600)
            .map(|step| bar_heights(level, step as f32 * 0.01).unwrap())
            .collect()
    }

    fn range(samples: &[[f32; 3]], bar: usize) -> (f32, f32) {
        samples
            .iter()
            .fold((f32::MAX, f32::MIN), |(low, high), heights| {
                (low.min(heights[bar]), high.max(heights[bar]))
            })
    }

    fn mean(samples: &[[f32; 3]]) -> f32 {
        samples.iter().flatten().sum::<f32>() / (samples.len() * 3) as f32
    }

    #[test]
    fn silent_apps_show_no_indicator() {
        assert_eq!(bar_heights(0.0, 1.0), None);
        assert_eq!(bar_heights(LEVEL_SHOWN - 0.001, 1.0), None);
        assert_eq!(bar_heights(f32::NAN, 1.0), None);
        assert_eq!(bar_heights(-1.0, 1.0), None);
        assert_eq!(bar_heights(f32::NEG_INFINITY, 1.0), None);
        assert!(bar_heights(LEVEL_SHOWN, 1.0).is_some(), "at the threshold");
    }

    #[test]
    fn bars_stay_within_the_indicator_at_any_level_and_time() {
        let levels = [LEVEL_SHOWN, 0.1, 0.5, 0.8, 1.0, 5.0, f32::INFINITY];
        let times = [
            0.0,
            0.3,
            2.9,
            5.99,
            BAR_LOOP,
            -4.0,
            1e7,
            f32::NAN,
            f32::INFINITY,
        ];
        for level in levels {
            for time in times {
                for height in bar_heights(level, time).unwrap() {
                    assert!(
                        (MIN_BAR..=1.0).contains(&height),
                        "{level} {time}: {height}"
                    );
                }
            }
        }
        assert_eq!(bar_heights(5.0, 1.7), bar_heights(1.0, 1.7), "clamped");
    }

    #[test]
    fn at_a_normal_level_each_bar_swings_over_most_of_the_height() {
        let samples = bar_samples(0.8);
        for bar in 0..3 {
            let (low, high) = range(&samples, bar);
            assert!(high - low >= 0.5, "bar {bar}: {low}..{high}");
            assert!(low < 0.25, "bar {bar} drops low: {low}");
        }
        let (_, high) = range(&bar_samples(1.0), 1);
        assert!(high > 0.95, "full level nearly fills it: {high}");
    }

    #[test]
    fn near_silence_keeps_the_bars_low_and_still() {
        let samples = bar_samples(LEVEL_SHOWN);
        for bar in 0..3 {
            let (low, high) = range(&samples, bar);
            assert!(
                low >= MIN_BAR && high < MIN_BAR + 0.03,
                "bar {bar}: {low}..{high}"
            );
        }
    }

    #[test]
    fn louder_sound_gives_taller_bars_and_a_bigger_swing() {
        let levels = [LEVEL_SHOWN, 0.1, 0.3, 0.5, 0.7, 0.9, 1.0];
        let samples: Vec<_> = levels.iter().map(|&level| bar_samples(level)).collect();
        for pair in samples.windows(2) {
            assert!(mean(&pair[1]) > mean(&pair[0]));
            for bar in 0..3 {
                let swing = |samples: &[[f32; 3]]| {
                    let (low, high) = range(samples, bar);
                    high - low
                };
                assert!(swing(&pair[1]) > swing(&pair[0]), "bar {bar}");
            }
        }
    }

    #[test]
    fn the_three_bars_move_out_of_step() {
        let samples = bar_samples(0.8);
        let apart = samples
            .iter()
            .filter(|[a, b, c]| {
                (a - b).abs() > 0.05 && (b - c).abs() > 0.05 && (a - c).abs() > 0.05
            })
            .count();
        assert!(apart > samples.len() / 2, "{apart} of {}", samples.len());
        let peak_at = |bar: usize| {
            let (_, high) = range(&samples, bar);
            samples
                .iter()
                .position(|heights| heights[bar] == high)
                .unwrap()
        };
        assert!(peak_at(0) != peak_at(1) && peak_at(1) != peak_at(2) && peak_at(0) != peak_at(2));
    }

    #[test]
    fn bars_move_smoothly_and_repeat_after_the_loop() {
        let level = 1.0;
        let frame = ANIMATION_FRAME.as_secs_f32();
        for step in 0..180 {
            let time = step as f32 * frame;
            let now = bar_heights(level, time).unwrap();
            let next = bar_heights(level, time + frame).unwrap();
            for (a, b) in now.iter().zip(next) {
                assert!((a - b).abs() < 0.15, "{time}: {a} -> {b}");
            }
        }
        for time in [0.0, 0.4, 2.5] {
            let now = bar_heights(level, time).unwrap();
            let later = bar_heights(level, time + BAR_LOOP).unwrap();
            for (a, b) in now.iter().zip(later) {
                assert!((a - b).abs() < 1e-4, "{time}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn bar_time_wraps_at_the_loop() {
        assert_eq!(bar_time(Duration::ZERO), 0.0);
        assert_eq!(bar_time(Duration::from_millis(1500)), 1.5);
        assert_eq!(bar_time(Duration::from_secs(6)), 0.0, "at the loop");
        assert!((bar_time(Duration::from_millis(5999)) - 5.999).abs() < 1e-6);
        let days = Duration::from_secs(40 * 86_400) + Duration::from_millis(250);
        assert!((bar_time(days) - 0.25).abs() < 1e-6, "precise after weeks");
    }

    #[test]
    fn the_wide_threshold_is_the_sum_of_the_row_parts_with_a_usable_slider() {
        let handle = 12.0 + 20.0 + 110.0 + 2.0 * 4.0;
        for (slots, count, threshold) in [
            (NO_SLOTS, 3.0, 456.0),
            (NO_PLAYBACK, 5.0, 508.0),
            (ALL_SLOTS, 6.0, 534.0),
        ] {
            let buttons = count * 22.0 + (count - 1.0) * 4.0;
            let parts = 2.0 * 4.0 + handle + 120.0 + 32.0 + 56.0 + buttons + 4.0 * 4.0;
            assert_eq!(wide_row_min_width(slots), parts, "{slots:?}");
            assert_eq!(parts, threshold, "{slots:?}");
        }
    }

    #[test]
    fn the_narrow_slider_gets_the_room_the_shorter_name_leaves() {
        let slider = |width: f32| {
            width - 2.0 * ROW_PADDING - (12.0 + 20.0 + NARROW_NAME_WIDTH + 8.0) - 8.0 - 32.0
        };
        for (panel, room) in [(MACOS_PANEL_WIDTH, 140.0), (LINUX_PANEL_WIDTH, 188.0)] {
            assert_eq!(slider(popover(panel)), room, "{panel}");
        }
        assert_eq!(
            slider(min_narrow_width(NO_PLAYBACK)),
            61.0,
            "the narrowest supported width"
        );
        const { assert!(NARROW_NAME_WIDTH < NAME_WIDTH) };
    }

    #[test]
    fn the_row_layout_turns_wide_exactly_at_the_threshold() {
        for slots in [NO_SLOTS, NO_PLAYBACK, ALL_SLOTS] {
            let layout = |width| row_layout(width, slots);
            let threshold = wide_row_min_width(slots);
            assert_eq!(layout(0.0), RowLayout::Narrow);
            assert_eq!(layout(-10.0), RowLayout::Narrow);
            assert_eq!(layout(f32::NAN), RowLayout::Narrow);
            assert_eq!(layout(threshold - 0.5), RowLayout::Narrow);
            assert_eq!(layout(threshold), RowLayout::Wide);
            assert_eq!(layout(threshold + 0.5), RowLayout::Wide);
            assert_eq!(layout(f32::INFINITY), RowLayout::Wide);
        }
    }

    #[test]
    fn a_width_between_the_two_thresholds_is_wide_only_without_playback() {
        for width in [508.0, 520.0, 533.5] {
            assert_eq!(row_layout(width, NO_PLAYBACK), RowLayout::Wide, "{width}");
            assert_eq!(row_layout(width, ALL_SLOTS), RowLayout::Narrow, "{width}");
        }
    }

    #[test]
    fn the_usual_widths_get_their_layout() {
        let window = tokens::WINDOW_WIDTH - tokens::WINDOW_SIDEBAR - 2.0 * tokens::WINDOW_PADDING;
        for slots in [NO_SLOTS, NO_PLAYBACK, ALL_SLOTS] {
            for panel in PANEL_WIDTHS.into_iter().chain([tokens::PANEL_WIDTH]) {
                let layout = row_layout(popover(panel), slots);
                assert_eq!(layout, RowLayout::Narrow, "{panel}");
            }
            assert_eq!(row_layout(window, slots), RowLayout::Wide, "{slots:?}");
        }
    }

    #[test]
    fn each_offered_function_adds_one_slot_to_the_three_every_row_has() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let slots = |offered: &[Capability]| {
            let base = Capabilities::NONE.with(Capability::PerAppVolume, Support::Available);
            RowSlots::of(&offered.iter().fold(base, |capabilities, capability| {
                capabilities.with(*capability, Support::Available)
            }))
        };
        let (equalizer, device, playback) = (
            Capability::AppEqualizer,
            Capability::AppOutput,
            Capability::PerAppPlayback,
        );
        assert_eq!(slots(&[]), NO_SLOTS);
        assert_eq!(NO_SLOTS.count(), 3);
        for one in [equalizer, device, playback] {
            assert_eq!(slots(&[one]).count(), 4, "{one:?}");
        }
        assert_eq!(slots(&[equalizer, device]), NO_PLAYBACK);
        assert_eq!(NO_PLAYBACK.count(), 5);
        assert_eq!(slots(&[device, playback]).count(), 5);
        assert_eq!(slots(&[equalizer, device, playback]), ALL_SLOTS);
        assert_eq!(ALL_SLOTS.count(), 6);
        assert_eq!(RowSlots::of(&Capabilities::ALL), ALL_SLOTS);
    }

    #[test]
    fn the_meter_and_the_buttons_fit_the_narrow_button_line() {
        assert_eq!(METER_BARS, 22);
        assert_eq!(METER_WIDTH, 22.0 * 3.0 + 21.0 * 1.0);
        let room =
            |width: f32, slots: RowSlots| width - 2.0 * ROW_PADDING - METER_WIDTH - slots.width();
        for (slots, buttons, macos, linux) in [
            (NO_SLOTS, 3.0 * 22.0 + 2.0 * 4.0, 139.0, 187.0),
            (NO_PLAYBACK, 5.0 * 22.0 + 4.0 * 4.0, 87.0, 135.0),
            (ALL_SLOTS, 6.0 * 22.0 + 5.0 * 4.0, 61.0, 109.0),
        ] {
            assert_eq!(slots.width(), buttons, "{slots:?}");
            for (panel, space) in [(MACOS_PANEL_WIDTH, macos), (LINUX_PANEL_WIDTH, linux)] {
                assert_eq!(room(popover(panel), slots), space, "{panel}, {slots:?}");
            }
            let narrowest = min_narrow_width(slots);
            assert_eq!(narrowest, 8.0 + 87.0 + 8.0 + buttons, "{slots:?}");
            assert_eq!(room(narrowest, slots), METER_BUTTONS_GAP, "just fits");
            assert_eq!(row_layout(narrowest, slots), RowLayout::Narrow);
        }
        const { assert!(METER_HEIGHT <= BUTTON_LINE_HEIGHT) };
    }

    #[test]
    fn shown_bands_rise_at_once_and_fall_slowly_to_the_floor() {
        let zero = [0.0; METER_BARS];
        let full = [1.0; METER_BARS];
        let step = Duration::from_millis(100);
        assert_eq!(smooth_bands(&zero, &full, step), full, "attack is instant");
        assert_eq!(smooth_bands(&zero, &full, Duration::ZERO), full);
        let fallen = smooth_bands(&full, &zero, step);
        assert!(
            fallen.iter().all(|&band| (band - 0.8).abs() < 1e-5),
            "{fallen:?}"
        );
        let mut shown = full;
        for _ in 0..5 {
            shown = smooth_bands(&shown, &zero, step);
        }
        assert!(
            shown.iter().all(|&band| band.abs() < 1e-5),
            "gone after 0.5 s"
        );
        assert_eq!(
            smooth_bands(&zero, &zero, Duration::from_secs(10)),
            zero,
            "never negative"
        );
        let half = [0.5; METER_BARS];
        assert_eq!(
            smooth_bands(&full, &half, Duration::from_secs(10)),
            half,
            "falls no lower than the reading"
        );
        assert_eq!(
            smooth_bands(&half, &half, step),
            half,
            "a steady reading stays"
        );
        let mut odd = zero;
        odd[0] = 3.0;
        odd[1] = -1.0;
        odd[2] = f32::NAN;
        let clamped = smooth_bands(&odd, &odd, step);
        assert_eq!(
            clamped[..3],
            [1.0, 0.0, 0.0],
            "never above 1, below 0 or NaN"
        );
    }

    #[test]
    fn meter_bars_follow_the_bands_from_a_flat_floor() {
        let flat = MeterBar {
            height: MIN_BAR,
            lit: false,
        };
        assert_eq!(
            meter_bars(&[0.0; METER_BARS]),
            [flat; METER_BARS],
            "silence"
        );
        let full = meter_bars(&[1.0; METER_BARS]);
        assert!(full.iter().all(|bar| bar.height == 1.0 && bar.lit));
        let mut bands = [0.0; METER_BARS];
        bands[0] = LEVEL_SHOWN / 2.0;
        bands[1] = LEVEL_SHOWN;
        bands[2] = 2.0;
        bands[3] = -1.0;
        bands[4] = f32::NAN;
        bands[5] = 0.5;
        let bars = meter_bars(&bands);
        assert!(!bars[0].lit, "below the shown level");
        assert!(bars[1].lit, "at the shown level");
        assert_eq!(bars[2].height, 1.0, "clamped");
        assert_eq!(bars[3], flat);
        assert_eq!(bars[4], flat);
        assert!((bars[5].height - (MIN_BAR + (1.0 - MIN_BAR) * 0.5)).abs() < 1e-6);
        assert!(bars.iter().all(|bar| (MIN_BAR..=1.0).contains(&bar.height)));
    }

    #[test]
    fn a_narrow_row_is_two_lines_and_a_wide_row_one() {
        assert_eq!(row_height(RowLayout::Wide), tokens::MIXER_ROW_HEIGHT);
        assert_eq!(
            row_height(RowLayout::Narrow),
            NARROW_LINE_HEIGHT + tokens::ICON_BUTTON
        );
        assert!(row_height(RowLayout::Narrow) > row_height(RowLayout::Wide));
        assert_eq!(row_gap(RowLayout::Wide), tokens::ROW_GAP);
        assert!(
            row_gap(RowLayout::Narrow) > row_gap(RowLayout::Wide),
            "two-line rows are kept apart more"
        );
    }

    #[test]
    fn mixer_height_for_zero_one_and_many_rows_with_and_without_notice() {
        let top = HEADER_HEIGHT + DIVIDER_ROW_HEIGHT;
        assert_eq!(top, 2.0 * (tokens::ICON_BUTTON + tokens::GAP));
        for layout in [RowLayout::Narrow, RowLayout::Wide] {
            let (row, gap) = (row_height(layout), row_gap(layout));
            assert_eq!(
                mixer_height(0, false, layout),
                top + tokens::EMPTY_STATE_HEIGHT,
                "{layout:?}"
            );
            assert_eq!(mixer_height(1, false, layout), top + row);
            assert_eq!(mixer_height(3, false, layout), top + 3.0 * row + 2.0 * gap);
            assert_eq!(
                mixer_height(1, true, layout) - mixer_height(1, false, layout),
                tokens::NOTICE_HEIGHT + tokens::GAP
            );
            assert_eq!(
                mixer_height(MAX_VISIBLE_ROWS + 1, false, layout),
                mixer_height(MAX_VISIBLE_ROWS, false, layout),
                "capped"
            );
            assert!(
                mixer_height(MAX_VISIBLE_ROWS, false, layout)
                    > mixer_height(MAX_VISIBLE_ROWS - 1, false, layout)
            );
            assert_eq!(
                mixer_height(40, true, layout),
                mixer_height(MAX_VISIBLE_ROWS, true, layout)
            );
        }
        assert_eq!(
            mixer_height(0, false, RowLayout::Narrow),
            mixer_height(0, false, RowLayout::Wide),
            "the empty state does not depend on the layout"
        );
        assert_eq!(
            mixer_height(3, false, RowLayout::Narrow),
            top + 3.0 * 50.0 + 2.0 * NARROW_ROW_GAP
        );
        assert_eq!(
            mixer_height(3, false, RowLayout::Wide),
            top + 3.0 * 32.0 + 2.0 * 2.0
        );
    }

    #[test]
    fn the_list_index_counts_an_open_balance_row_above() {
        let order = list(&["a", "b", "c"]);
        assert_eq!(list_index(&order, "a", None), Some(0));
        assert_eq!(list_index(&order, "c", None), Some(2));
        assert_eq!(list_index(&order, "a", Some("a")), Some(0), "below it");
        assert_eq!(list_index(&order, "b", Some("a")), Some(2));
        assert_eq!(list_index(&order, "c", Some("a")), Some(3));
        assert_eq!(list_index(&order, "b", Some("c")), Some(1), "after it");
        assert_eq!(list_index(&order, "b", Some("gone")), Some(1));
        assert_eq!(list_index(&order, "x", None), None);
        assert_eq!(list_index(&[], "a", None), None);
    }

    #[test]
    fn the_balance_row_adds_its_height_only_while_shown() {
        assert_eq!(balance_row_space(false), 0.0);
        assert_eq!(balance_row_space(true), tokens::ICON_BUTTON + tokens::GAP);
    }

    #[test]
    fn the_balance_button_hides_without_a_balance_and_is_lit_only_while_open() {
        for open in [false, true] {
            assert_eq!(balance_button(None, open), None);
            for balance in [-100, -1, 0, 1, 100] {
                assert_eq!(balance_button(Some(balance), open), Some(open), "{balance}");
            }
        }
    }

    #[test]
    fn a_volume_changes_the_sound_off_100_or_while_muted() {
        for (volume, muted, changed) in [
            (100, false, false),
            (99, false, true),
            (101, false, true),
            (0, false, true),
            (200, false, true),
            (100, true, true),
            (50, true, true),
        ] {
            let mut app = app("A", Some("a"));
            (app.volume, app.muted) = (volume, muted);
            assert_eq!(volume_changed(&app), changed, "{volume} {muted}");
        }
    }

    #[test]
    fn a_balance_changes_the_sound_only_off_the_centre() {
        for (balance, changed) in [(-100, true), (-1, true), (0, false), (1, true), (100, true)] {
            assert_eq!(balance_changed(balance), changed, "{balance}");
        }
    }

    #[test]
    fn an_output_of_its_own_is_a_change_also_while_the_device_is_away() {
        let mut app = app("A", Some("a"));
        assert!(!output_changed(&app), "the system default");
        for connected in [true, false] {
            app.output = Some(crate::service::AppOutput {
                uid: "hdmi".into(),
                name: "HDMI".into(),
                connected,
            });
            assert!(output_changed(&app), "connected: {connected}");
        }
    }

    #[test]
    fn a_change_is_heard_only_while_the_tap_works_and_the_boost_plays() {
        use crate::service::{AppOutput, Lost};
        let failed = Some(TapError::ProcessesGone);
        let lost = |lost| {
            let why = BoostProblem::Helper;
            Some(ReplayProblem { lost, why })
        };
        let (boost, equalizer) = (lost(Lost::Boost), lost(Lost::Equalizer));
        for (volume, muted, tap_error, boost_problem, heard) in [
            (100, false, None, None, false),
            (50, false, None, None, true),
            (150, false, None, None, true),
            (100, true, None, None, true),
            (50, false, failed.clone(), None, false),
            (150, false, failed.clone(), None, false),
            (100, true, failed.clone(), None, false),
            (101, false, None, boost, false),
            (150, false, None, boost, false),
            (150, false, None, equalizer, false),
            (80, false, None, equalizer, true),
            (99, false, None, equalizer, true),
            (100, false, None, equalizer, false),
            (80, false, failed.clone(), equalizer, false),
        ] {
            let at = format!("{volume} {muted} {tap_error:?} {boost_problem:?}");
            let mut app = app("A", Some("a"));
            (app.volume, app.muted) = (volume, muted);
            (app.tap_error, app.boost_problem) = (tap_error, boost_problem);
            assert_eq!(volume_heard(&app), heard, "{at}");
        }
        for (balance, connected, tap_error, heard) in [
            (0, None, None, [false, false]),
            (-1, Some(true), None, [true, true]),
            (1, Some(false), None, [true, false]),
            (0, Some(true), None, [false, true]),
            (30, Some(true), failed.clone(), [false, false]),
            (30, Some(false), failed, [false, false]),
        ] {
            let at = format!("{balance} {connected:?} {tap_error:?}");
            let mut app = app("A", Some("a"));
            app.balance = balance;
            app.output = connected.map(|connected| AppOutput {
                uid: "hdmi".into(),
                name: "HDMI".into(),
                connected,
            });
            app.tap_error = tap_error;
            for problem in [None, boost, equalizer] {
                app.boost_problem = problem;
                let now = [balance_heard(&app), output_heard(&app)];
                assert_eq!(now, heard, "{at} {problem:?}");
            }
        }
    }

    #[test]
    fn a_failed_tap_leaves_the_reset_and_the_sort_order_to_the_setting() {
        let mut half = app("Half", Some("a"));
        half.volume = 50;
        let mut left = app("Left", Some("b"));
        left.balance = -30;
        for (mut app, resets) in [(half, true), (left, false)] {
            let before = (
                shows_reset(&app),
                is_changed(&app),
                active_group(false, &app),
            );
            assert_eq!((before.0, before.1), (resets, true), "{}", app.name);
            app.tap_error = Some(TapError::ProcessesGone);
            let after = (
                shows_reset(&app),
                is_changed(&app),
                active_group(false, &app),
            );
            assert_eq!(after, before, "{}", app.name);
        }
    }

    #[test]
    fn a_change_adds_its_words_as_a_second_line() {
        let tooltip = |changed| changed_tooltip("Mute".into(), changed, "Changed".into());
        assert_eq!(tooltip(false), "Mute");
        assert_eq!(tooltip(true), "Mute\nChanged");
    }

    #[test]
    fn an_app_balance_row_adds_one_control_and_a_row_gap() {
        for layout in [RowLayout::Narrow, RowLayout::Wide] {
            assert_eq!(app_balance_row_space(false, layout), 0.0);
            assert_eq!(
                app_balance_row_space(true, layout),
                tokens::ICON_BUTTON + row_gap(layout)
            );
            assert!(
                app_balance_row_space(true, layout) < row_height(layout) + row_gap(layout),
                "shorter than an app row"
            );
        }
    }

    #[test]
    fn the_row_balance_button_is_lit_only_while_open() {
        let plain = app("A", Some("a"));
        assert_eq!(row_balance_button(&plain, false), Some(false), "centred");
        assert_eq!(
            row_balance_button(&plain, true),
            Some(true),
            "open at the centre"
        );
        for balance in [-100, -1, 1, 100] {
            let mut off = plain.clone();
            off.balance = balance;
            assert_eq!(row_balance_button(&off, false), Some(false), "{balance}");
            assert_eq!(row_balance_button(&off, true), Some(true), "{balance}");
        }
        let mut denied = plain;
        denied.controllable = false;
        denied.balance = 30;
        assert_eq!(row_balance_button(&denied, false), None);
        assert_eq!(row_balance_button(&denied, true), None);
    }

    /// `app` with the equalizer of `setting` as the service shows it.
    fn tuned(mut app: AudioApp, setting: crate::service::Setting) -> AudioApp {
        app.equalizer = setting.equalizer.unwrap_or_default();
        app.equalizer_own = setting.equalizer;
        app.equalizer_bands = setting.equalizer_bands();
        app.equalizer_points = setting.playing_points();
        app
    }

    #[test]
    fn the_equalizer_button_needs_a_controllable_app() {
        use crate::service::Setting;
        let plain = app("A", Some("a"));
        assert_eq!(row_equalizer_button(&plain, false), Some(false), "flat");
        assert_eq!(row_equalizer_button(&plain, true), Some(true), "open");
        for preset in &EqPreset::ALL[1..] {
            let tuned = tuned(plain.clone(), Setting::default().with_equalizer(*preset));
            assert_eq!(row_equalizer_button(&tuned, false), Some(false), "closed");
            assert_eq!(row_equalizer_button(&tuned, true), Some(true), "open");
        }
        let mut denied = tuned(plain, Setting::default().with_equalizer(EqPreset::Rock));
        denied.controllable = false;
        assert_eq!(row_equalizer_button(&denied, false), None);
        assert_eq!(row_equalizer_button(&denied, true), None);
    }

    #[test]
    fn a_problem_is_a_visible_text_only_for_an_app_that_can_be_controlled() {
        let fine = app("A", Some("a"));
        assert_eq!(problem_label(&fine), None);
        let mut left_out = fine.clone();
        left_out.master_left_out = true;
        assert_eq!(problem_label(&left_out), None, "that is no failure");
        let mut failed = fine.clone();
        failed.tap_error = Some(TapError::ProcessesGone);
        assert_eq!(
            problem_label(&failed).as_deref(),
            Some("The app's audio processes are gone.")
        );
        for lost in [Lost::Boost, Lost::Equalizer] {
            let mut app = fine.clone();
            let why = BoostProblem::SeveralDevices;
            app.boost_problem = Some(ReplayProblem { lost, why });
            assert!(problem_label(&app).is_some());
            assert_eq!(problem_label(&app), reason_label(&app), "{lost:?}");
        }
        let mut denied = fine;
        (denied.controllable, denied.denial) = (false, Some(Denial::CallApp));
        assert_eq!(problem_label(&denied), None);
        assert!(reason_label(&denied).is_some());
    }

    #[test]
    fn the_equalizer_tooltip_names_the_masters_choice_only_while_it_shapes_the_app() {
        use crate::service::Setting;
        let follower = {
            let mut app = app("A", Some("a"));
            app.equalizer = EqPreset::Rock.into();
            app.equalizer_bands = [3; BANDS];
            app
        };
        let own = tuned(
            follower.clone(),
            Setting::default().with_equalizer(EqPreset::Pop),
        );
        let lost = |lost| {
            Some(ReplayProblem {
                lost,
                why: BoostProblem::Helper,
            })
        };
        let failed = Some(TapError::ProcessesGone);
        type Change = Box<dyn Fn(&mut AudioApp)>;
        let cases: [(&str, Change, _, _); 5] = [
            ("fine", Box::new(|_| ()), "Rock", "Pop"),
            (
                "left out",
                Box::new(|app| app.master_left_out = true),
                "Default",
                "Pop",
            ),
            (
                "failed",
                Box::new(move |app| app.tap_error = failed.clone()),
                "Default",
                "Pop",
            ),
            (
                "lost",
                Box::new(move |app| app.boost_problem = lost(Lost::Equalizer)),
                "Default",
                "Pop",
            ),
            (
                "a boost lost",
                Box::new(move |app| app.boost_problem = lost(Lost::Boost)),
                "Rock",
                "Pop",
            ),
        ];
        for (what, change, follows, owns) in cases {
            for (app, name) in [(&follower, follows), (&own, owns)] {
                let mut app = app.clone();
                change(&mut app);
                assert_eq!(
                    row_equalizer_tooltip(&app, &Presets::default()),
                    format!("Equalizer: {name}"),
                    "{what}"
                );
            }
        }
    }

    #[test]
    fn opening_one_extra_row_closes_the_other_and_a_second_click_closes_it() {
        use AppExtra::{Balance, Equalizer};
        use ExtraRow::{DeviceBalance, MasterEqualizer};
        let app = |key: &str, extra| ExtraRow::App(key.to_string(), extra);
        let rows = [
            DeviceBalance,
            MasterEqualizer,
            app("a", Balance),
            app("a", Equalizer),
            app("b", Balance),
            app("b", Equalizer),
        ];
        for clicked in &rows {
            assert_eq!(
                toggle_extra(None, clicked.clone()),
                Some(clicked.clone()),
                "{clicked:?} opens"
            );
            assert_eq!(
                toggle_extra(Some(clicked.clone()), clicked.clone()),
                None,
                "{clicked:?} again closes"
            );
            for open in rows.iter().filter(|open| *open != clicked) {
                assert_eq!(
                    toggle_extra(Some(open.clone()), clicked.clone()),
                    Some(clicked.clone()),
                    "{clicked:?} takes the place of {open:?}"
                );
            }
        }
    }

    #[test]
    fn an_extra_row_names_its_app_and_its_equalizer_target() {
        use AppExtra::{Balance, Equalizer};
        let app = |key: &str, extra| ExtraRow::App(key.to_string(), extra);
        assert_eq!(ExtraRow::DeviceBalance.app(), None);
        assert_eq!(ExtraRow::DeviceBalance.equalizer(), None);
        assert_eq!(ExtraRow::MasterEqualizer.app(), None);
        assert_eq!(
            ExtraRow::MasterEqualizer.equalizer(),
            Some(EqTarget::Master)
        );
        assert_eq!(app("a", Balance).app(), Some(("a", Balance)));
        assert_eq!(app("a", Balance).equalizer(), None);
        assert_eq!(app("a", Equalizer).app(), Some(("a", Equalizer)));
        assert_eq!(
            app("a", Equalizer).equalizer(),
            Some(EqTarget::App("a".to_string()))
        );
        assert_eq!(EqTarget::of_strip(SPEAKERS_STRIP), EqTarget::Master);
        assert_eq!(
            EqTarget::of_strip("com.apple.Music"),
            EqTarget::App("com.apple.Music".to_string())
        );
        assert_eq!(EqTarget::of_strip(""), EqTarget::App(String::new()));
    }

    /// Every choice in chip order: the presets, then "Custom".
    fn choices() -> Vec<EqChoice> {
        EqPreset::ALL
            .into_iter()
            .map(EqChoice::Preset)
            .chain([EqChoice::Custom])
            .collect()
    }

    /// The selected chips of `shown`.
    fn selected(shown: EqShown) -> Vec<EqChip> {
        shown
            .chips(EqMode::Sliders, &Presets::default())
            .into_iter()
            .filter(|(_, on)| *on)
            .map(|(chip, _)| chip)
            .collect()
    }

    #[test]
    fn an_app_selects_default_while_following_and_its_own_choice_otherwise() {
        use crate::service::Setting;
        let plain = app("A", Some("a"));
        let order: Vec<EqChip> = std::iter::once(EqChip::Default)
            .chain(choices().into_iter().map(EqChip::Choice))
            .collect();
        assert_eq!(order.len(), 10);
        let following = EqShown::of_app(&plain);
        assert_eq!(
            following
                .chips(EqMode::Sliders, &Presets::default())
                .into_iter()
                .map(|(chip, _)| chip)
                .collect::<Vec<_>>(),
            order,
            "Default first, then the presets and Custom"
        );
        assert_eq!(selected(following), [EqChip::Default]);
        let mut follows_rock = plain.clone();
        follows_rock.equalizer = EqPreset::Rock.into();
        follows_rock.equalizer_bands = [3; BANDS];
        assert_eq!(selected(EqShown::of_app(&follows_rock)), [EqChip::Default]);
        for choice in choices() {
            let own = tuned(plain.clone(), Setting::default().with_equalizer(choice));
            assert_eq!(
                selected(EqShown::of_app(&own)),
                [EqChip::Choice(choice)],
                "own {choice:?}"
            );
        }
        let own_flat = tuned(plain, Setting::default().with_equalizer(EqPreset::Flat));
        assert_eq!(
            selected(EqShown::of_app(&own_flat)),
            [EqChip::Choice(EqPreset::Flat.into())],
            "an own Flat is Flat, not Default"
        );
    }

    #[test]
    fn the_master_has_no_default_chip_and_selects_its_choice() {
        for choice in choices() {
            let master = EqSetting::default().with_choice(choice);
            let shown = EqShown::of_master(master);
            assert_eq!(
                shown
                    .chips(EqMode::Sliders, &Presets::default())
                    .into_iter()
                    .map(|(chip, _)| chip)
                    .collect::<Vec<_>>(),
                choices()
                    .into_iter()
                    .map(EqChip::Choice)
                    .collect::<Vec<_>>()
            );
            assert_eq!(selected(shown), [EqChip::Choice(choice)]);
            assert_eq!(shown.bands, master.bands());
        }
    }

    #[test]
    fn the_cell_counts_match_the_chips_and_reset() {
        assert_eq!(
            (app_eq_cells(0), master_eq_cells(0)),
            (12, 11),
            "Default, nine choices, Save preset and Reset; the same without Default"
        );
        let app_shown = EqShown::of_app(&app("A", Some("a")));
        assert_eq!(
            app_shown.cells(0),
            app_shown.chips(EqMode::Sliders, &Presets::default()).len() + 2
        );
        assert_eq!(app_shown.cells(0), app_eq_cells(0));
        let master = EqShown::of_master(EqSetting::default());
        assert_eq!(
            master.cells(0),
            master.chips(EqMode::Sliders, &Presets::default()).len() + 2
        );
        assert_eq!(master.cells(0), master_eq_cells(0));
    }

    #[test]
    fn choice_names_and_the_equalizer_tooltips() {
        let names: Vec<String> = EqShown::of_app(&app("A", Some("a")))
            .chips(EqMode::Sliders, &Presets::default())
            .into_iter()
            .map(|(chip, _)| chip.label(&Presets::default()))
            .collect();
        assert_eq!(
            names,
            [
                "Default",
                "Flat",
                "Rock",
                "Pop",
                "Jazz",
                "Classical",
                "Bass boost",
                "Treble boost",
                "Vocal",
                "Custom"
            ]
        );
        assert_eq!(
            EqChip::Default.description().as_deref(),
            Some("Follow the equalizer for all apps")
        );
        for choice in choices() {
            assert_eq!(EqChip::Choice(choice).description(), None);
            assert_eq!(
                EqChip::Choice(choice).name_tooltip(&Presets::default()),
                None
            );
            assert_eq!(EqChip::Choice(choice).id(), choice.id());
        }
        assert_eq!(EqChip::Default.id(), "default");
        assert!(
            choices().iter().all(|choice| choice.id() != "default"),
            "the chips' ids differ"
        );
        let tooltip = |choice| {
            let mut app = app("A", Some("a"));
            app.equalizer = choice;
            row_equalizer_tooltip(&app, &Presets::default())
        };
        assert_eq!(tooltip(EqChoice::default()), "Equalizer: Flat");
        assert_eq!(
            tooltip(EqPreset::TrebleBoost.into()),
            "Equalizer: Treble boost"
        );
        assert_eq!(tooltip(EqChoice::Custom), "Equalizer: Custom");
        assert_eq!(
            master_equalizer_tooltip(EqPreset::Rock.into(), &Presets::default()),
            "Equalizer for all apps: Rock"
        );
        assert_eq!(
            master_equalizer_tooltip(EqChoice::Custom, &Presets::default()),
            "Equalizer for all apps: Custom"
        );
    }

    #[test]
    fn the_master_button_shows_only_where_offered_and_is_lit_only_while_open() {
        for open in [false, true] {
            assert_eq!(master_equalizer_button(true, open), Some(open));
            assert_eq!(master_equalizer_button(false, open), None);
        }
    }

    /// The least mixer width for `cells` equalizer cells on one line.
    fn cells_width(cells: f32) -> f32 {
        2.0 * ROW_PADDING + cells * EQ_CHIP_MIN_WIDTH + (cells - 1.0) * ROW_PART_GAP
    }

    /// The lines `equalizer_row` draws for `cells` cells, `per_line` on a line.
    fn drawn_lines(cells: usize, per_line: usize) -> usize {
        cells.div_ceil(per_line)
    }

    #[test]
    fn the_cells_take_as_few_even_lines_as_their_width_allows() {
        // (cells that fit on a line, the lines and cells per line from there) for an app's
        // 11 cells and the master's 10.
        for (cells, shapes) in [
            (
                app_eq_cells(0),
                &[
                    (12, (1, 12)),
                    (11, (2, 6)),
                    (6, (2, 6)),
                    (5, (3, 4)),
                    (4, (3, 4)),
                    (3, (4, 3)),
                    (2, (6, 2)),
                    (1, (12, 1)),
                ][..],
            ),
            (
                master_eq_cells(0),
                &[
                    (11, (1, 11)),
                    (10, (2, 6)),
                    (6, (2, 6)),
                    (5, (3, 4)),
                    (4, (3, 4)),
                    (3, (4, 3)),
                    (2, (6, 2)),
                    (1, (11, 1)),
                ][..],
            ),
        ] {
            for &(fit, expected) in shapes {
                let width = cells_width(fit as f32);
                assert_eq!(
                    equalizer_lines(cells, width),
                    expected,
                    "{cells}: {fit} fit"
                );
                assert_eq!(
                    equalizer_lines(cells, width + 0.5),
                    expected,
                    "{cells}: {fit} fit, a bit more"
                );
            }
            assert_eq!(
                equalizer_lines(cells, cells_width(cells as f32) - 0.5).0,
                2,
                "{cells}: just under one line"
            );
            for width in [cells_width(cells as f32) + 5000.0, f32::MAX, f32::INFINITY] {
                assert_eq!(equalizer_lines(cells, width), (1, cells), "{width}");
            }
            for width in [0.0, -10.0, f32::NAN, f32::NEG_INFINITY, 50.0] {
                assert_eq!(equalizer_lines(cells, width), (cells, 1), "{width}");
            }
        }
        assert_eq!(equalizer_lines(0, 548.0), (1, 1), "no cells: one line");
        let window = tokens::WINDOW_WIDTH - tokens::WINDOW_SIDEBAR - 2.0 * tokens::WINDOW_PADDING;
        assert_eq!(window, 548.0);
        assert_eq!(
            equalizer_lines(app_eq_cells(0), window),
            (3, 4),
            "main window, an app: 4, 4 and 4"
        );
        assert_eq!(
            equalizer_lines(master_eq_cells(0), window),
            (3, 4),
            "main window, the master: 4, 4 and 3"
        );
        for panel in PANEL_WIDTHS {
            for (cells, last) in [(app_eq_cells(0), 3), (master_eq_cells(0), 2)] {
                let (lines, per_line) = equalizer_lines(cells, popover(panel));
                assert_eq!((lines, per_line), (4, 3), "{panel}, {cells}");
                assert_eq!(
                    cells - (lines - 1) * per_line,
                    last,
                    "{panel}: the last line"
                );
                assert!(
                    cells_width(per_line as f32) <= popover(panel),
                    "{panel}: the cells fit"
                );
            }
        }
    }

    #[test]
    fn every_width_draws_exactly_the_lines_measured_and_the_cells_fit() {
        for cells in [app_eq_cells(0), master_eq_cells(0)] {
            for step in 0..=3000 {
                let width = step as f32 * 0.5;
                let (lines, per_line) = equalizer_lines(cells, width);
                assert_eq!(drawn_lines(cells, per_line), lines, "{cells} at {width}");
                assert!(per_line >= 1 && per_line <= cells, "{cells} at {width}");
                assert!(
                    per_line == 1 || cells_width(per_line as f32) <= width,
                    "{cells} at {width}: {per_line} cells fit"
                );
                assert!(
                    (lines - 1) * per_line < cells,
                    "{cells} at {width}: no empty line"
                );
            }
        }
    }

    #[test]
    fn an_equalizer_row_adds_its_lines_and_a_gap_only_while_shown() {
        let sliders = EQ_SLIDERS_HEIGHT;
        assert_eq!(EQ_SLIDERS_HEIGHT, 152.0);
        let line = tokens::ICON_BUTTON + ROW_PART_GAP;
        for layout in [RowLayout::Narrow, RowLayout::Wide] {
            for width in [0.0, 332.0, 548.0, 600.0, f32::INFINITY] {
                assert_eq!(app_equalizer_row_space(None, 0, layout, width), 0.0);
                assert_eq!(master_equalizer_row_space(None, 0, width), 0.0);
            }
            assert_eq!(
                app_equalizer_row_space(SLIDERS, 0, layout, cells_width(12.0)),
                app_balance_row_space(true, layout) + ROW_PART_GAP + line + sliders,
                "the switch and one cell line are each as tall as a balance row"
            );
            assert_eq!(
                app_equalizer_row_space(SLIDERS, 0, layout, cells_width(12.0) - 0.5),
                3.0 * line + sliders + row_gap(layout),
                "just under one line"
            );
            assert_eq!(
                app_equalizer_row_space(SLIDERS, 0, layout, 548.0),
                4.0 * line + sliders + row_gap(layout)
            );
            for width in [
                popover(MACOS_PANEL_WIDTH),
                popover(LINUX_PANEL_WIDTH),
                332.0,
            ] {
                assert_eq!(
                    app_equalizer_row_space(SLIDERS, 0, layout, width),
                    5.0 * line + sliders + row_gap(layout),
                    "{width}"
                );
            }
            assert_eq!(
                app_equalizer_row_space(SLIDERS, 0, layout, 0.0),
                13.0 * line + sliders + row_gap(layout),
                "one cell per line"
            );
        }
        assert_eq!(
            master_equalizer_row_space(SLIDERS, 0, cells_width(11.0)),
            2.0 * line + sliders + tokens::GAP
        );
        assert_eq!(
            master_equalizer_row_space(SLIDERS, 0, cells_width(11.0) - 0.5),
            3.0 * line + sliders + tokens::GAP
        );
        assert_eq!(
            master_equalizer_row_space(SLIDERS, 0, 548.0),
            4.0 * 26.0 + 152.0 + 8.0
        );
        for width in [
            popover(MACOS_PANEL_WIDTH),
            popover(LINUX_PANEL_WIDTH),
            332.0,
        ] {
            assert_eq!(
                master_equalizer_row_space(SLIDERS, 0, width),
                5.0 * line + sliders + tokens::GAP,
                "{width}"
            );
        }
        assert_eq!(
            master_equalizer_row_space(SLIDERS, 0, 0.0),
            12.0 * line + sliders + tokens::GAP
        );
        let wide = row_layout(548.0, ALL_SLOTS);
        assert_eq!(wide, RowLayout::Wide);
        assert_eq!(
            app_equalizer_row_space(SLIDERS, 0, wide, 548.0),
            4.0 * 26.0 + 152.0 + 2.0
        );
        let narrow = row_layout(332.0, ALL_SLOTS);
        assert_eq!(narrow, RowLayout::Narrow);
        assert_eq!(
            app_equalizer_row_space(SLIDERS, 0, narrow, 332.0),
            5.0 * 26.0 + 152.0 + NARROW_ROW_GAP
        );
        let threshold = wide_row_min_width(ALL_SLOTS);
        for width in [threshold - 0.5, threshold] {
            let layout = row_layout(width, ALL_SLOTS);
            assert_eq!(
                app_equalizer_row_space(SLIDERS, 0, layout, width),
                line + equalizer_row_height(app_eq_cells(0), width) + row_gap(layout),
                "{width}"
            );
        }
        for width in [0.0, 200.0, 332.0, 548.0, 1200.0] {
            for cells in [app_eq_cells(0), master_eq_cells(0)] {
                let (_, per_line) = equalizer_lines(cells, width);
                assert_eq!(
                    equalizer_row_height(cells, width),
                    drawn_lines(cells, per_line) as f32 * line + sliders,
                    "{cells} at {width}"
                );
            }
        }
    }

    #[test]
    fn the_graph_makes_the_row_higher_by_the_difference_to_the_sliders() {
        use crate::ui::graph::{CONTROL_LINES, GRAPH_BODY_HEIGHT, GRAPH_HEIGHT};
        for width in [0.0, 332.0, 548.0, 1200.0] {
            for cells in [app_eq_cells(0), master_eq_cells(0)] {
                let row = |mode| switched_equalizer_row_height(mode, cells, width);
                let switch = BALANCE_ROW_HEIGHT + ROW_PART_GAP;
                assert_eq!(
                    row(EqMode::Sliders),
                    switch + equalizer_row_height(cells, width)
                );
                assert_eq!(
                    row(EqMode::Points) - row(EqMode::Sliders),
                    GRAPH_BODY_HEIGHT - EQ_SLIDERS_HEIGHT
                );
            }
            for layout in [RowLayout::Narrow, RowLayout::Wide] {
                assert_eq!(
                    app_equalizer_row_space(Some(EqMode::Points), 0, layout, width),
                    switched_equalizer_row_height(EqMode::Points, app_eq_cells(0), width)
                        + row_gap(layout)
                );
            }
            assert_eq!(
                master_equalizer_row_space(Some(EqMode::Points), 0, width),
                switched_equalizer_row_height(EqMode::Points, master_eq_cells(0), width)
                    + tokens::GAP
            );
        }
        assert_eq!(
            app_equalizer_row_space(Some(EqMode::Points), 0, RowLayout::Wide, 548.0),
            (4.0 + CONTROL_LINES) * 26.0 + GRAPH_HEIGHT + 2.0
        );
        assert_eq!(
            master_equalizer_row_space(Some(EqMode::Points), 0, 548.0),
            (4.0 + CONTROL_LINES) * 26.0 + GRAPH_HEIGHT + 8.0
        );
    }

    #[test]
    fn own_points_select_custom_in_the_graph_only() {
        let points = EqSetting::default().with_choice(EqChoice::Points);
        let custom = EqSetting::default().with_choice(EqChoice::Custom);
        let on = |setting, mode| {
            let chips = EqShown::of_master(setting)
                .chips(mode, &Presets::default())
                .into_iter();
            chips
                .filter_map(|(chip, on)| on.then_some(chip))
                .collect::<Vec<_>>()
        };
        let own = [EqChip::Choice(EqChoice::Custom)];
        assert_eq!(on(points, EqMode::Points), own);
        assert_eq!(on(points, EqMode::Sliders), []);
        assert_eq!(on(custom, EqMode::Sliders), own);
        let rock = EqSetting::default().with_choice(EqPreset::Rock);
        for mode in EqMode::ALL {
            assert_eq!(on(rock, mode), [EqChip::Choice(EqPreset::Rock.into())]);
        }
    }

    #[test]
    fn reset_has_work_only_for_an_own_custom_curve_off_zero() {
        let mut music = app("Music", Some("com.apple.Music"));
        music.equalizer = EqChoice::Custom;
        music.equalizer_own = Some(EqChoice::Custom);
        assert!(
            !EqShown::of_app(&music).reset_enabled(EqMode::Sliders),
            "custom, all zeros"
        );
        for band in [0, 4, 9] {
            for db in [-12, -1, 1, 12] {
                let mut bands = [0; BANDS];
                bands[band] = db;
                music.equalizer_bands = bands;
                assert!(
                    EqShown::of_app(&music).reset_enabled(EqMode::Sliders),
                    "band {band} at {db}"
                );
                let master = EqSetting::default().with_curve(bands.map(i64::from));
                assert!(
                    EqShown::of_master(master).reset_enabled(EqMode::Sliders),
                    "master {band} {db}"
                );
                assert!(
                    !EqShown::of_master(master.with_choice(EqPreset::Rock))
                        .reset_enabled(EqMode::Sliders),
                    "master Rock, kept {band} {db}"
                );
            }
        }
        for db in [12, -12] {
            music.equalizer_bands = [db; BANDS];
            assert!(
                EqShown::of_app(&music).reset_enabled(EqMode::Sliders),
                "every band at {db}"
            );
        }
        music.equalizer_own = None;
        music.equalizer_bands = [5; BANDS];
        assert!(
            !EqShown::of_app(&music).reset_enabled(EqMode::Sliders),
            "following a custom master"
        );
        for preset in EqPreset::ALL {
            music.equalizer = EqChoice::Preset(preset);
            music.equalizer_own = Some(EqChoice::Preset(preset));
            for bands in [[0; 10], [3; 10], [-12; 10]] {
                music.equalizer_bands = bands;
                assert!(
                    !EqShown::of_app(&music).reset_enabled(EqMode::Sliders),
                    "{preset:?} {bands:?}"
                );
            }
        }
        assert!(
            !EqShown::of_master(EqSetting::default()).reset_enabled(EqMode::Sliders),
            "flat master"
        );
        assert!(
            !EqShown::of_master(EqSetting::default().with_curve([0; BANDS]))
                .reset_enabled(EqMode::Sliders),
            "flat custom master"
        );
    }

    #[test]
    fn band_labels_read_in_whole_hertz_then_kilohertz() {
        assert_eq!(
            BAND_HZ.map(band_label),
            [
                "31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"
            ]
        );
        assert_eq!(band_label(999.0), "999");
        assert_eq!(band_label(1000.0), "1k");
        assert_eq!(band_accessibility_label(31.25), "31 Hz");
        assert_eq!(band_accessibility_label(500.0), "500 Hz");
        assert_eq!(band_accessibility_label(1000.0), "1 kHz");
        assert_eq!(band_accessibility_label(16000.0), "16 kHz");
    }

    #[test]
    fn band_values_show_a_sign_only_off_zero() {
        assert_eq!(band_value_text(-12), "−12");
        assert_eq!(band_value_text(-1), "−1");
        assert_eq!(band_value_text(0), "0");
        assert_eq!(band_value_text(1), "+1");
        assert_eq!(band_value_text(12), "+12");
    }

    #[test]
    fn a_dragged_band_value_is_whole_and_within_range() {
        assert_eq!(band_from_slider(0.0), 0);
        assert_eq!(band_from_slider(2.4), 2);
        assert_eq!(band_from_slider(-2.6), -3);
        assert_eq!(band_from_slider(12.0), 12);
        assert_eq!(band_from_slider(-12.0), -12);
        assert_eq!(band_from_slider(13.0), 12);
        assert_eq!(band_from_slider(-500.0), -12);
        assert_eq!(band_from_slider(f32::NAN), 0);
    }

    #[test]
    fn an_extra_row_slider_is_held_only_while_a_press_on_its_open_row_lasts() {
        let bands = [-12, -1, 0, 1, 12, 3, 0, 0, -5, 7];
        let (a, b) = ("a".to_string(), "b".to_string());
        let held = hold_after_change(Some(a.clone()), true);
        assert_eq!(held.as_ref(), Some(&a));
        assert!(still_held(held.as_ref(), true, Some(&a)));
        assert_eq!(band_slider_values(bands, Some(3))[3], None, "mid-drag");
        assert!(!still_held(held.as_ref(), false, Some(&a)), "released");
        let stepped = hold_after_change(Some(a.clone()), false);
        assert_eq!(stepped, None);
        assert!(!still_held(stepped.as_ref(), true, Some(&a)));
        assert_eq!(
            band_slider_values(bands, stepped.map(|_| 3)),
            bands.map(Some)
        );
        assert_eq!(hold_after_change(None::<String>, true), None, "no open row");
        assert!(!still_held(held.as_ref(), true, None), "closed");
        assert!(!still_held(held.as_ref(), true, Some(&b)), "another app");
        assert!(!still_held(None, true, Some(&a)), "nothing held");
        assert!(!still_held::<String>(None, true, None));
    }

    #[test]
    fn only_the_dragged_band_slider_keeps_the_users_value() {
        let bands = [-12, -1, 0, 1, 12, 3, 0, 0, -5, 7];
        assert_eq!(band_slider_values(bands, None), bands.map(Some));
        for dragged in [0, 4, BANDS - 1] {
            let values = band_slider_values(bands, Some(dragged));
            for band in 0..BANDS {
                let wanted = (band != dragged).then_some(bands[band]);
                assert_eq!(values[band], wanted, "dragging {dragged}, band {band}");
            }
        }
        assert_eq!(
            band_slider_values(bands, Some(BANDS)),
            bands.map(Some),
            "a band out of range holds none"
        );
    }

    #[test]
    fn a_playing_curve_counts_as_changed_for_the_active_order() {
        use crate::service::Setting;
        let plain = app("A", Some("a"));
        let group = |setting: Setting| active_group(false, &tuned(plain.clone(), setting));
        assert_eq!(group(Setting::default().with_equalizer(EqPreset::Jazz)), 1);
        assert_eq!(group(Setting::default()), 2);
        assert_eq!(
            group(Setting::default().with_equalizer_curve([0, 0, 0, 0, 3, 0, 0, 0, 0, 0])),
            1
        );
        assert_eq!(
            group(Setting::default().with_equalizer_curve([0; 10])),
            2,
            "custom but flat"
        );
    }

    #[test]
    fn row_balance_tooltips_name_the_side() {
        assert_eq!(row_balance_tooltip(0), "Balance: Centre");
        assert_eq!(row_balance_tooltip(-30), "Balance: L 30");
        assert_eq!(row_balance_tooltip(100), "Balance: R 100");
    }

    #[test]
    fn an_off_centre_balance_counts_as_changed_for_the_active_order() {
        let mut app = app("A", Some("a"));
        assert_eq!(active_group(false, &app), 2);
        app.balance = -20;
        assert_eq!(active_group(false, &app), 1);
        assert_eq!(active_group(true, &app), 0, "playing still wins");
    }

    #[test]
    fn a_dragged_balance_is_whole_snapped_and_in_range() {
        assert_eq!(balance_from_slider(0.0), 0);
        assert_eq!(balance_from_slider(4.4), 0, "rounds to 4, in the snap zone");
        assert_eq!(balance_from_slider(4.6), 5, "rounds to 5, just outside");
        assert_eq!(balance_from_slider(-4.6), -5);
        assert_eq!(balance_from_slider(-3.0), 0);
        assert_eq!(balance_from_slider(-30.2), -30);
        assert_eq!(balance_from_slider(99.5), 100);
        assert_eq!(balance_from_slider(100.0), 100);
        assert_eq!(balance_from_slider(-100.0), -100);
        assert_eq!(balance_from_slider(180.0), 100);
        assert_eq!(balance_from_slider(f32::NAN), 0);
        assert_eq!(balance_from_slider(f32::NEG_INFINITY), -100);
    }

    #[test]
    fn balance_labels_name_the_side() {
        assert_eq!(balance_label(0), "Centre");
        assert_eq!(balance_label(-30), "L 30");
        assert_eq!(balance_label(30), "R 30");
        assert_eq!(balance_label(1), "R 1");
        assert_eq!(balance_label(-1), "L 1");
        assert_eq!(balance_label(100), "R 100");
        assert_eq!(balance_label(-100), "L 100");
        assert_eq!(balance_label(500), "R 100");
        assert_eq!(balance_label(i32::MIN), "L 100");
    }

    #[test]
    fn the_system_default_lines_and_tooltips_read_in_english() {
        let lines = app_device_menu(&[], None);
        assert_eq!(lines[0].label, "System default");
        assert_eq!(
            app_device_tooltip(None),
            "Plays on the system default — click to choose a device"
        );
        let gone = crate::service::AppOutput {
            uid: "x".into(),
            name: "Old".into(),
            connected: false,
        };
        assert_eq!(
            app_device_tooltip(Some(&gone)),
            "Old is not connected; playing on the system default"
        );
    }

    #[test]
    fn the_output_picker_and_widget_name_the_device_or_no_output() {
        let desk = CurrentDevice::Listed(output_device("desk", "Desk"));
        let none = CurrentDevice::None;
        assert_eq!(output_name(&desk), "Desk");
        assert_eq!(output_name(&none), "No output");
        assert_eq!(
            output_tooltip(&desk, true),
            "Output: Desk — click to switch"
        );
        assert_eq!(
            output_tooltip(&none, true),
            "Output: No output — click to switch"
        );
        assert_eq!(
            output_widget_tooltip(&desk, true),
            "Output: Desk — open the mixer to switch"
        );
        assert_eq!(
            output_widget_tooltip(&none, true),
            "Output: No output — open the mixer to switch"
        );
        for tooltip in [output_tooltip, output_widget_tooltip] {
            assert_eq!(tooltip(&desk, false), "Output: Desk", "nothing to switch");
            assert_eq!(tooltip(&none, false), "Output: No output");
            let unread = i18n::text_in("en", "audio.output.unread_tooltip", &[]);
            for choosable in [true, false] {
                assert_eq!(tooltip(&CurrentDevice::Unread, choosable), unread);
            }
        }
    }

    fn output_device(uid: &str, name: &str) -> OutputDevice {
        OutputDevice {
            uid: uid.into(),
            name: name.into(),
            transport: toolcrab_platform::Transport::Headphones,
        }
    }

    #[test]
    fn the_current_device_is_listed_none_or_unread() {
        let devices = [
            output_device("speakers", "Speakers"),
            output_device("desk", "Desk"),
        ];
        let present = |uid: &str| DefaultDevice::Present(uid.into());
        let failed = DefaultDevice::Failed(TapError::NoAudioThread);
        let [_, desk] = devices.clone();
        let listed = CurrentDevice::Listed(desk);
        for (default, devices, current) in [
            (present("desk"), &devices[..], listed.clone()),
            (present("gone"), &devices[..], CurrentDevice::None),
            (present("desk"), &[], CurrentDevice::None),
            (DefaultDevice::Missing, &devices[..], CurrentDevice::None),
            (failed.clone(), &devices[..], CurrentDevice::Unread),
            (failed, &[], CurrentDevice::Unread),
        ] {
            assert_eq!(CurrentDevice::of(&default, devices), current, "{default:?}");
        }
        assert_eq!(listed.output_icon(), Lucide::Headphones);
        for current in [CurrentDevice::None, CurrentDevice::Unread] {
            assert_eq!(current.output_icon(), Lucide::Speaker);
        }
    }

    #[test]
    fn an_unread_device_is_neither_none_nor_a_code_in_each_language() {
        use toolcrab_platform::os_words::{LINUX, MACOS, WINDOWS};
        let locales = i18n::available();
        assert_eq!(locales.len(), 12);
        for side in ["output", "input"] {
            for locale in locales.iter().copied() {
                for os in [MACOS, LINUX, WINDOWS] {
                    let none = i18n::text_for(locale, &os, &format!("audio.{side}.none"), &[]);
                    for part in ["unread", "unread_tooltip"] {
                        let key = format!("audio.{side}.{part}");
                        let text = i18n::text_for(locale, &os, &key, &[]);
                        let at = format!("{locale} {key}: {text}");
                        assert_ne!(text, key, "{at}");
                        assert!(!text.contains(&none), "{at}");
                        assert!(!text.contains("%{"), "{at}");
                        assert!(!text.contains(|c: char| c.is_numeric()), "{at}");
                        let english = i18n::text_for("en", &os, &key, &[]);
                        assert_eq!(text == english, locale == "en", "{at}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_name_for_a_screen_reader_holds_the_apps_whole_name() {
        let long = "A Very Long Application Name ".repeat(8) + "End";
        for name in [
            "Music",
            long.as_str(),
            "Tom & \"Jerry\"",
            "L’app <b>'x'</b>",
            "100 %{os} %{app}",
            "音楽",
        ] {
            let app = app(name, Some("com.example.app"));
            assert_eq!(app_volume_name(&app), format!("Volume of {name}"));
            assert_eq!(app_equalizer_name(&app), format!("Equalizer of {name}"));
            assert_eq!(app_balance_name(&app), format!("Balance of {name}"));
        }
    }

    #[test]
    fn an_app_without_a_name_is_named_by_its_id_or_its_process() {
        for blank in ["", " ", "\t\n"] {
            let known = app(blank, Some("com.example.app"));
            assert_eq!(app_volume_name(&known), "Volume of com.example.app");
            assert_eq!(app_equalizer_name(&known), "Equalizer of com.example.app");
            assert_eq!(app_balance_name(&known), "Balance of com.example.app");
            let unknown = app(blank, None);
            assert_eq!(app_volume_name(&unknown), "Volume of Process 100");
            assert_eq!(app_equalizer_name(&unknown), "Equalizer of Process 100");
            assert_eq!(app_balance_name(&unknown), "Balance of Process 100");
        }
        let short = app("X", None);
        assert_eq!(app_volume_name(&short), "Volume of X");
    }

    #[test]
    fn the_masters_names_say_which_one() {
        assert_eq!(device_volume_name(AudioSide::Output), "Master volume");
        assert_eq!(device_volume_name(AudioSide::Input), "Microphone volume");
        assert_eq!(master_equalizer_name(), "Master equalizer");
        assert_eq!(device_balance_name(), "Master balance");
    }

    #[test]
    fn the_names_tell_owners_and_controls_apart_in_every_language() {
        let app = "Tom & \"Jerry\"";
        for locale in i18n::available() {
            let of_app = [
                "audio.row.volume_of",
                "audio.row.balance_of",
                "audio.row.equalizer_of",
            ]
            .map(|key| i18n::text_in(locale, key, &[("app", &app)]));
            for name in &of_app {
                assert_eq!(name.matches(app).count(), 1, "{locale}: {name}");
                assert!(
                    name.len() > app.len() && !name.contains("%{"),
                    "{locale}: {name}"
                );
            }
            let of_master = [
                "audio.master.volume",
                "audio.master.microphone_volume",
                "audio.master.equalizer_name",
                "audio.master.balance",
            ]
            .map(|key| i18n::text_in(locale, key, &[]));
            let names: BTreeSet<_> = of_app.iter().chain(&of_master).collect();
            assert_eq!(names.len(), 7, "{locale}: {names:?}");
            let setting = i18n::text_in(
                locale,
                "settings.specs.audio.master_equalizer_on.label",
                &[],
            );
            assert_eq!(of_master[2], setting, "{locale}: one word for the master");
        }
    }

    #[test]
    fn the_ui_reason_is_a_sentence_and_the_command_reason_stays_english() {
        let denied = |bundle: Option<&str>| {
            let denial =
                crate::service::denial(bundle.map(toolcrab_platform::AppId::parse).as_ref(), false);
            AudioApp {
                controllable: false,
                denial,
                reason: denial.map(|denial| denial.to_string()),
                ..app("App", bundle)
            }
        };
        let zoom = denied(Some("us.zoom.xos"));
        assert_eq!(
            reason_label(&zoom).unwrap(),
            "It is a call app; changing its audio can break calls. To control it anyway, turn on “Allow volume control for call apps” in Settings → Audio."
        );
        assert_eq!(
            zoom.reason.as_deref(),
            Some("it is a call app; changing its audio can break calls"),
            "the commands' text"
        );
        assert_eq!(
            reason_label(&denied(Some("com.ableton.live.12"))).unwrap(),
            "It is a music production app that manages its own audio."
        );
        assert_eq!(
            reason_label(&denied(Some("org.toolcrab.Toolcrab"))).unwrap(),
            "It is Toolcrab itself."
        );
        assert_eq!(
            reason_label(&denied(None)).unwrap(),
            "It has no bundle id, so its volume could not be remembered."
        );
        assert_eq!(reason_label(&app("Music", Some("com.apple.Music"))), None);
        assert_eq!(
            reason_label(&app("zoom.us", Some("us.zoom.xos"))),
            None,
            "a call app allowed in Settings is controllable"
        );
    }

    #[test]
    fn the_call_app_reason_names_the_switch_and_page_in_every_language() {
        let locales = i18n::available();
        assert_eq!(locales.len(), 12);
        for locale in locales {
            let setting = i18n::text_in(locale, "settings.specs.audio.allow_call_apps.label", &[]);
            let page = i18n::text_in(locale, "settings.pages.audio", &[]);
            let reason = i18n::text_in(
                locale,
                "audio.reason.call_app",
                &[("setting", &setting), ("page", &page)],
            );
            assert!(reason.contains(&setting), "{locale}: {reason}");
            assert!(reason.contains(&page), "{locale}: {reason}");
            assert!(!reason.contains("%{"), "{locale}: {reason}");
            let other = i18n::text_in(locale, "audio.reason.pro_audio", &[]);
            assert!(!other.contains(&setting), "{locale}: {other}");
        }
    }

    #[test]
    fn a_failed_tap_names_its_cause() {
        let failed = |error: TapError| AudioApp {
            reason: Some(error.to_string()),
            tap_error: Some(error),
            ..app("Music", Some("com.apple.Music"))
        };
        assert_eq!(
            reason_label(&failed(TapError::ProcessesGone)).unwrap(),
            "The app's audio processes are gone."
        );
        assert_eq!(
            reason_label(&failed(TapError::NoOutputDevice)).unwrap(),
            "There is no audio output device."
        );
        assert_eq!(
            reason_label(&failed(TapError::NoMicrophoneAccess)).unwrap(),
            "Toolcrab is not allowed to use the microphone."
        );
        let refused = reason_label(&failed(TapError::Refused {
            step: "create the tap",
            status: -50,
        }))
        .unwrap();
        assert!(
            refused.starts_with("macOS refused the audio tap; the audio capture permission"),
            "{refused}"
        );
        assert!(
            refused.ends_with("Screen & System Audio Recording."),
            "{refused}"
        );
        let failed_step = reason_label(&failed(TapError::Failed {
            step: "capture the app's sound",
            status: 0x8889_0004_u32 as i32,
        }))
        .unwrap();
        assert_eq!(
            failed_step,
            "Toolcrab could not control this app's sound. Set its volume again; if that does not \
             help, restart Toolcrab. The log says why."
        );
        let mut windows = failed(TapError::Failed {
            step: "x",
            status: 1,
        });
        windows.reason = None;
        assert!(!permission_refused(&[windows]), "no permission notice");
    }

    #[test]
    fn a_failed_tap_shows_no_step_and_no_number_in_each_language() {
        use toolcrab_platform::os_words::{LINUX, MACOS, WINDOWS};
        let locales = i18n::available();
        assert_eq!(locales.len(), 12);
        let step = "create the tap";
        let mut errors = vec![
            TapError::ProcessesGone,
            TapError::NoOutputDevice,
            TapError::NoMicrophoneAccess,
            TapError::MicrophoneAccessPending,
            TapError::NoAudioThread,
        ];
        for status in [0, 1, -50, i32::MIN, i32::MAX, 0x8889_0004_u32 as i32] {
            errors.push(TapError::Refused { step, status });
            errors.push(TapError::Failed { step, status });
        }
        for error in &errors {
            let app = AudioApp {
                reason: Some(error.to_string()),
                tap_error: Some(error.clone()),
                ..app("Music", Some("com.apple.Music"))
            };
            let key = tap_error_key(error);
            let english = i18n::text_in("en", key, &[]);
            assert_eq!(reason_label(&app).unwrap(), english, "{error:?}");
            for locale in locales.iter().copied() {
                for os in [MACOS, LINUX, WINDOWS] {
                    let text = i18n::text_for(locale, &os, key, &[]);
                    let at = format!("{locale} {error:?}: {text}");
                    assert_ne!(text, key, "{at}");
                    assert!(!text.contains(step), "{at}");
                    assert!(!text.contains("%{"), "{at}");
                    assert!(!text.contains(|c: char| c.is_numeric()), "{at}");
                    let source = i18n::text_for("en", &os, key, &[]);
                    assert_eq!(text == source, locale == "en", "{at}");
                }
            }
        }
    }

    #[test]
    fn a_boost_not_in_effect_names_why_and_drops_the_boost_colour() {
        let at = |volume: u16, problem: Option<BoostProblem>| AudioApp {
            volume,
            boost_problem: problem.map(|why| ReplayProblem {
                lost: Lost::Boost,
                why,
            }),
            ..app("Edge", Some("exe:c:/edge.exe"))
        };
        assert!(shows_boost(&at(150, None)));
        assert_eq!(reason_label(&at(150, None)), None);
        assert!(!shows_boost(&at(100, None)));
        let cases = [
            (BoostProblem::Helper, "sound comes from a helper process"),
            (BoostProblem::SeveralDevices, "plays on several devices"),
            (
                BoostProblem::StartedToolcrab,
                "Toolcrab was started from this app",
            ),
            (
                BoostProblem::CaptureFailed,
                "the system stopped the boosted copy",
            ),
        ];
        for (problem, words) in cases {
            let app = at(150, Some(problem));
            assert!(!shows_boost(&app), "{problem:?}");
            let reason = reason_label(&app).unwrap();
            assert!(reason.starts_with("Plays at 100%"), "{reason}");
            assert!(reason.contains(words), "{reason}");
        }
        let failed = AudioApp {
            tap_error: Some(TapError::ProcessesGone),
            ..at(150, Some(BoostProblem::Helper))
        };
        assert_eq!(
            reason_label(&failed).unwrap(),
            "The app's audio processes are gone.",
            "a failed tap comes first"
        );
        for locale in i18n::available() {
            for key in ["helper", "devices", "toolcrab", "capture"] {
                let text = i18n::text_in(
                    locale,
                    &format!("audio.reason.boost.{key}"),
                    &[("percent", &"100 %")],
                );
                assert!(text.contains("100 %"), "{locale} {key}: {text}");
                assert!(!text.contains("%{"), "{locale} {key}: {text}");
            }
        }
    }

    #[test]
    fn master_rows_follow_the_capabilities_the_devices_and_the_listening_choice() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let all = Capabilities::ALL;
        let no_levels = all
            .with(Capability::OutputLevel, Support::Absent)
            .with(Capability::InputLevel, Support::Absent);
        let off = master_rows(&all, true, true, true, false);
        assert_eq!(
            off,
            MasterRows {
                speakers: true,
                input_picker: true,
                mic: true,
                meter_slot: true,
                speakers_meter: true,
                listen_button: true,
                mic_meter: false,
            },
            "listening off: the mic row and its button show, its meter does not"
        );
        assert!(master_rows(&all, true, true, true, true).mic_meter);
        assert_eq!(
            master_rows(&no_levels, true, true, true, true),
            MasterRows {
                speakers: true,
                input_picker: true,
                mic: true,
                ..MasterRows::default()
            },
            "no levels: sliders only, no meter slot, no listening button"
        );
        let mic_only = all.with(Capability::OutputLevel, Support::Absent);
        for listening in [false, true] {
            assert_eq!(
                master_rows(&mic_only, true, true, true, listening),
                MasterRows {
                    speakers: true,
                    input_picker: true,
                    mic: true,
                    meter_slot: true,
                    speakers_meter: false,
                    listen_button: true,
                    mic_meter: listening,
                },
                "macOS: the speakers row keeps a blank slot so both sliders start alike"
            );
        }
        let mic_only_no_input = master_rows(&mic_only, true, false, false, true);
        assert!(
            !mic_only_no_input.meter_slot,
            "no microphone: no slot at all"
        );
        assert!(!mic_only_no_input.listen_button && !mic_only_no_input.mic_meter);
        let no_input = master_rows(&all, true, false, false, true);
        assert!(no_input.speakers && no_input.speakers_meter && no_input.meter_slot);
        assert!(!no_input.mic && !no_input.input_picker && !no_input.listen_button);
        assert!(!no_input.mic_meter, "no device, nothing to record");
        let only_input = master_rows(&all, false, true, true, true);
        assert!(!only_input.speakers && !only_input.speakers_meter);
        assert!(only_input.mic_meter && only_input.meter_slot);
        let no_choice = all.with(Capability::InputChoice, Support::Absent);
        assert!(!master_rows(&no_choice, true, true, true, false).input_picker);
        assert!(
            !master_rows(&all, true, true, false, false).input_picker,
            "an empty input list hides the picker"
        );
        let no_mixer = all.with(Capability::PerAppVolume, Support::Absent);
        assert!(!master_rows(&no_mixer, true, true, true, true).meter_slot);
        assert_eq!(
            master_rows(&all, false, false, false, true),
            MasterRows::default()
        );
    }

    #[test]
    fn closed_device_controls_show_no_device_rows_and_add_no_height() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let all = Capabilities::ALL;
        let listening = master_rows(&all, true, true, true, true);
        assert_eq!(listening.when_open(true), listening, "open: as before");
        let closed = listening.when_open(false);
        assert_eq!(closed, MasterRows::default());
        assert!(!closed.any() && !closed.mic_meter && !closed.speakers_meter);
        assert_eq!(master_rows_space(closed), 0.0);
        assert!(
            !mic_access_notice(closed, Some(&TapError::NoMicrophoneAccess)),
            "closed: no notice even when access is off"
        );
        assert_eq!(
            master_rows_space(listening),
            3.0 * (MASTER_ROW_HEIGHT + tokens::GAP)
        );
        assert!(listening.any());
        assert!(
            master_rows(&all, true, false, false, false).any(),
            "speakers only"
        );
        assert!(
            master_rows(&all, false, true, false, false).any(),
            "mic only"
        );
        let picker_only = MasterRows {
            input_picker: true,
            ..MasterRows::default()
        };
        assert!(picker_only.any());
        assert!(
            !master_rows(&all, false, false, false, true).any(),
            "no devices: nothing to open, so no button"
        );
        let no_levels = all
            .with(Capability::OutputLevel, Support::Absent)
            .with(Capability::InputLevel, Support::Absent);
        assert!(master_rows(&no_levels, true, true, true, true).any());
        assert!(!MasterRows::default().when_open(true).any());
    }

    #[test]
    fn the_device_controls_button_points_where_the_rows_go() {
        assert_eq!(
            device_controls_toggle(false),
            (Lucide::ChevronDown, "Show device controls".to_string())
        );
        assert_eq!(
            device_controls_toggle(true),
            (Lucide::ChevronUp, "Hide device controls".to_string())
        );
    }

    #[test]
    fn the_microphone_notice_shows_only_for_denied_access_while_listening() {
        use toolcrab_platform::Capabilities;
        let all = Capabilities::ALL;
        let denied = Some(&TapError::NoMicrophoneAccess);
        let listening = master_rows(&all, true, true, true, true);
        assert!(mic_access_notice(listening, denied));
        assert!(
            !mic_access_notice(listening, Some(&TapError::MicrophoneAccessPending)),
            "the system prompt is up: no notice yet"
        );
        assert!(!mic_access_notice(listening, None), "granted: running");
        let refused = TapError::Refused {
            step: "start the input device",
            status: 1,
        };
        assert!(!mic_access_notice(listening, Some(&refused)), "not access");
        let off = master_rows(&all, true, true, true, false);
        assert!(!mic_access_notice(off, denied), "listening off");
        let no_level = all.with(
            toolcrab_platform::Capability::InputLevel,
            toolcrab_platform::Support::Absent,
        );
        assert!(
            !mic_access_notice(master_rows(&no_level, true, true, true, true), denied),
            "no microphone level on this OS"
        );
        assert!(
            !mic_access_notice(master_rows(&all, true, false, false, true), denied),
            "no microphone"
        );
        assert_eq!(mic_notice_space(false), 0.0);
        assert_eq!(mic_notice_space(true), tokens::NOTICE_HEIGHT + tokens::GAP);
    }

    #[test]
    fn master_rows_space_counts_the_shown_rows() {
        let rows = |speakers, input_picker, mic| MasterRows {
            speakers,
            input_picker,
            mic,
            ..MasterRows::default()
        };
        let one = MASTER_ROW_HEIGHT + tokens::GAP;
        assert_eq!(master_rows_space(rows(false, false, false)), 0.0);
        assert_eq!(master_rows_space(rows(true, false, false)), one);
        assert_eq!(master_rows_space(rows(true, false, true)), 2.0 * one);
        assert_eq!(master_rows_space(rows(true, true, true)), 3.0 * one);
    }

    #[test]
    fn a_drag_keeps_its_start_until_a_step_that_is_no_drag() {
        let begun = drag_after_change(None, "a", true, || 40);
        assert_eq!(begun, Some(("a", 40)));
        assert_eq!(
            drag_after_change(begun, "a", true, || 3),
            Some(("a", 40)),
            "the same drag"
        );
        assert_eq!(
            drag_after_change(begun, "b", true, || 70),
            Some(("b", 70)),
            "another row's slider"
        );
        assert_eq!(
            drag_after_change(begun, "a", false, || 3),
            None,
            "an accessibility step"
        );
        assert_eq!(
            drag_after_change(None, "a", true, || 3),
            Some(("a", 3)),
            "the next drag starts anew"
        );
    }

    #[test]
    fn the_input_picker_lists_the_inputs_with_the_default_checked() {
        let device = |uid: &str| toolcrab_platform::OutputDevice {
            uid: uid.into(),
            name: uid.to_uppercase(),
            transport: toolcrab_platform::Transport::Other,
        };
        let inputs = [device("mic"), device("usb")];
        let lines = default_device_menu(&inputs, Some("usb"));
        let checked: Vec<_> = lines
            .iter()
            .map(|line| (line.label.as_str(), line.checked))
            .collect();
        assert_eq!(checked, [("MIC", false), ("USB", true)]);
        assert!(
            default_device_menu(&inputs, None)
                .iter()
                .all(|l| !l.checked)
        );
        assert!(default_device_menu(&[], Some("mic")).is_empty());
        let usb = CurrentDevice::Listed(device("usb"));
        let none = CurrentDevice::None;
        assert_eq!(input_name(&usb), "USB");
        assert_eq!(input_name(&none), "No input");
        assert_eq!(input_tooltip(&usb), "Input: USB — click to switch");
        assert_eq!(input_tooltip(&none), "Input: No input — click to switch");
        assert_eq!(listen_tooltip(false), "Listen to the microphone level");
        assert_eq!(listen_tooltip(true), "Stop listening");
    }

    #[test]
    fn db_text_is_the_gain_in_whole_decibels_with_a_real_minus() {
        for (volume, text) in [
            (0, "−∞ dB"),
            (1, "−80 dB"),
            (10, "−40 dB"),
            (32, "−20 dB"),
            (50, "−12 dB"),
            (71, "−6 dB"),
            (99, "0 dB"),
            (100, "0 dB"),
            (101, "0 dB"),
            (150, "+4 dB"),
            (200, "+6 dB"),
        ] {
            assert_eq!(db_text(volume), text, "{volume}");
        }
        assert_eq!(db_text(MAX_VOLUME + 50), "+6 dB", "clamped like the gain");
        assert!(!db_text(99).contains('-'), "never an ASCII hyphen");
        assert_eq!(db_note(50), "(−12 dB)");
        assert_eq!(db_note(0), "(−∞ dB)");
    }

    #[test]
    fn device_db_note_writes_the_device_db_like_the_apps() {
        for (percent, db, note) in [
            (0, Some(-96.0), Some("(−∞ dB)")),
            (0, Some(0.0), Some("(−∞ dB)")),
            (1, Some(-96.0), Some("(−96 dB)")),
            (1, Some(f32::NEG_INFINITY), Some("(−∞ dB)")),
            (50, Some(-12.4), Some("(−12 dB)")),
            (50, Some(-12.5), Some("(−13 dB)")),
            (99, Some(-0.4), Some("(0 dB)")),
            (100, Some(0.0), Some("(0 dB)")),
            (100, Some(-0.0), Some("(0 dB)")),
            (100, Some(6.0), Some("(+6 dB)")),
            (100, Some(0.5), Some("(+1 dB)")),
            (0, None, None),
            (50, None, None),
            (50, Some(f32::NAN), None),
            (50, Some(f32::INFINITY), None),
        ] {
            assert_eq!(
                device_db_note(percent, db).as_deref(),
                note,
                "{percent} {db:?}"
            );
        }
        assert_eq!(
            device_db_note(50, Some(-12.0)),
            Some(db_note(50)),
            "the apps' text"
        );
    }

    #[test]
    fn db_text_rounds_half_away_from_zero() {
        assert_eq!(whole_db(3.5), "+4 dB");
        assert_eq!(whole_db(-3.5), "−4 dB");
        assert_eq!(whole_db(2.5), "+3 dB");
        assert_eq!(whole_db(-0.4), "0 dB", "no minus sign on a rounded zero");
        assert_eq!(whole_db(0.0), "0 dB");
        assert_eq!(db_text(150), "+4 dB");
        assert_eq!(db_text(71), "−6 dB");
        assert_eq!(db_text(97), "−1 dB");
        assert_eq!(db_text(98), "0 dB");
    }

    #[test]
    fn a_signed_gain_is_rounded_to_its_step() {
        for (db, whole, tenths) in [
            (-12.0, "−12", "−12"),
            (-0.5, "−1", "−0.5"),
            (-0.04, "0", "0"),
            (0.0, "0", "0"),
            (0.3, "0", "+0.3"),
            (0.5, "+1", "+0.5"),
            (12.0, "+12", "+12"),
        ] {
            assert_eq!(signed(db, 1.0), whole, "{db} whole");
            assert_eq!(signed(db, 10.0), tenths, "{db} in tenths");
        }
    }

    #[test]
    fn decibels_and_band_names_take_their_unit_from_the_language() {
        for (locale, db, low, high) in [
            ("en", "−0.5 dB", "500 Hz", "16 kHz"),
            ("ru", "−0.5 дБ", "500 Гц", "16 кГц"),
            ("uk", "−0.5 дБ", "500 Гц", "16 кГц"),
            ("ja", "−0.5 dB", "500 Hz", "16 kHz"),
        ] {
            assert_eq!(signed_db_in(locale, -0.5, 10.0), db);
            assert_eq!(band_accessibility_label_in(locale, 500.0), low);
            assert_eq!(band_accessibility_label_in(locale, 16_000.0), high);
        }
    }

    #[test]
    fn the_popover_always_shows_rows_and_the_others_the_choice() {
        for chosen in MixerLayout::ALL {
            assert_eq!(
                shown_layout(chosen, Presentation::Popover),
                MixerLayout::Rows
            );
            assert_eq!(shown_layout(chosen, Presentation::Island), chosen);
            assert_eq!(shown_layout(chosen, Presentation::Window), chosen);
        }
    }

    #[test]
    fn the_layout_word_reads_back_and_junk_is_strips() {
        for layout in MixerLayout::ALL {
            assert_eq!(MixerLayout::from_config(layout.as_config()), layout);
        }
        assert_eq!(MixerLayout::default(), MixerLayout::Strips);
        for junk in ["", "Rows", "row", " rows", "columns", "rows "] {
            assert_eq!(
                MixerLayout::from_config(junk),
                MixerLayout::Strips,
                "{junk:?}"
            );
        }
    }

    #[test]
    fn selecting_a_strip_toggles_it() {
        assert_eq!(toggle_strip(None, "a").as_deref(), Some("a"));
        assert_eq!(
            toggle_strip(Some("a"), "a"),
            None,
            "the selected one clears"
        );
        assert_eq!(toggle_strip(Some("a"), "b").as_deref(), Some("b"));
        assert_eq!(
            toggle_strip(Some("b"), SPEAKERS_STRIP).as_deref(),
            Some(SPEAKERS_STRIP)
        );
        assert_eq!(toggle_strip(toggle_strip(None, "a").as_deref(), "a"), None);
    }

    #[test]
    fn a_stored_strip_of_an_absent_app_shows_none_and_is_kept() {
        let keys = selectable_strips(true, &["a".to_string(), "b".to_string()], &[]);
        assert_eq!(keys, [SPEAKERS_STRIP, "a", "b"]);
        assert_eq!(shown_strip(Some("b"), &keys), Some("b"));
        assert_eq!(
            shown_strip(Some(SPEAKERS_STRIP), &keys),
            Some(SPEAKERS_STRIP)
        );
        let stored = Some("gone");
        assert_eq!(shown_strip(stored, &keys), None);
        assert_eq!(shown_strip(stored, &[]), None, "an empty list at startup");
        assert_eq!(stored, Some("gone"), "the stored key stays");
        assert_eq!(shown_strip(None, &keys), None);
        let without_speakers = selectable_strips(false, &["a".to_string()], &[]);
        assert_eq!(without_speakers, ["a"]);
        assert_eq!(shown_strip(Some(SPEAKERS_STRIP), &without_speakers), None);
        assert!(selectable_strips(false, &[], &[]).is_empty());
    }

    #[test]
    fn an_app_that_cannot_be_controlled_cannot_be_selected() {
        let call = AudioApp {
            controllable: false,
            ..app("Call", Some("com.call"))
        };
        let apps = [
            app("Music", Some("com.music")),
            call,
            app("Video", Some("com.video")),
        ];
        let order = keys(&["com.music", "com.call", "com.video"]);
        let selectable = selectable_strips(true, &order, &apps);
        assert_eq!(selectable, [SPEAKERS_STRIP, "com.music", "com.video"]);
        assert_eq!(
            move_selection(&selectable, Some("com.music"), 1).as_deref(),
            Some("com.video"),
            "the arrows skip it"
        );
        assert_eq!(
            move_selection(&selectable, Some("com.video"), -1).as_deref(),
            Some("com.music")
        );
        let stored = Some("com.call");
        assert_eq!(
            shown_strip(stored, &selectable),
            None,
            "stored, shown as none"
        );
        assert_eq!(stored, Some("com.call"));
        let all_out = selectable_strips(false, &keys(&["com.call"]), &apps);
        assert!(
            all_out.is_empty(),
            "only uncontrollable apps: nothing to select"
        );
        assert_eq!(
            selectable_strips(false, &order, &[]),
            order,
            "a key without its app stays"
        );
    }

    #[test]
    fn a_held_pointer_refuses_every_strip_selection_change() {
        let changes = [
            StripChange::Step(-1),
            StripChange::Step(1),
            StripChange::Toggle("com.music".into()),
            StripChange::Toggle(SPEAKERS_STRIP.into()),
            StripChange::Move(-1),
            StripChange::Move(1),
        ];
        for change in &changes {
            assert!(strip_change_allowed(false, change), "{change:?}: free");
            assert!(!strip_change_allowed(true, change), "{change:?}: held");
        }
    }

    #[test]
    fn the_arrow_keys_walk_the_strips_without_wrapping() {
        let keys = selectable_strips(true, &["a".to_string(), "b".to_string()], &[]);
        let walk = |from: Option<&str>, delta| move_selection(&keys, from, delta);
        assert_eq!(walk(None, 1).as_deref(), Some(SPEAKERS_STRIP));
        assert_eq!(walk(None, -1).as_deref(), Some("b"));
        assert_eq!(walk(Some(SPEAKERS_STRIP), 1).as_deref(), Some("a"));
        assert_eq!(walk(Some("b"), 1).as_deref(), Some("b"), "the right end");
        assert_eq!(
            walk(Some(SPEAKERS_STRIP), -1).as_deref(),
            Some(SPEAKERS_STRIP),
            "the left end"
        );
        assert_eq!(walk(Some("gone"), 1).as_deref(), Some(SPEAKERS_STRIP));
    }

    #[test]
    fn fader_fractions_run_from_the_bottom_to_the_top() {
        assert_eq!(fader_fraction(0, 200), Some(0.0));
        assert_eq!(fader_fraction(200, 200), Some(1.0));
        assert_eq!(fader_fraction(100, 200), Some(0.5));
        assert_eq!(fader_fraction(50, 200), Some(0.25));
        assert_eq!(
            fader_fraction(100, 100),
            Some(1.0),
            "the top of a 100 % fader"
        );
        assert_eq!(fader_fraction(101, 100), None, "above the top");
        assert_eq!(fader_fraction(0, 0), None, "no range");
        assert_eq!(fader_fraction(1, 200), Some(0.005));
    }

    #[test]
    fn the_ticks_are_the_db_marks_with_zero_bold() {
        let ticks = fader_ticks(200);
        assert_eq!(
            ticks,
            [
                (1.0, false),
                (0.75, false),
                (0.5, true),
                (0.355, false),
                (0.25, false),
                (0.16, false),
                (0.05, false),
            ]
        );
        let texts: Vec<_> = FADER_TICKS.into_iter().map(db_text).collect();
        assert_eq!(
            texts,
            [
                "+6 dB", "+4 dB", "0 dB", "−6 dB", "−12 dB", "−20 dB", "−40 dB"
            ]
        );
        let up_to_100 = fader_ticks(100);
        assert_eq!(up_to_100.len(), 5, "no boost: no ticks above the top");
        assert_eq!(up_to_100[0], (1.0, true), "0 dB at the top");
        assert_eq!(up_to_100[4], (0.1, false));
        assert!(fader_ticks(0).is_empty());
    }

    #[test]
    fn the_strips_height_is_fixed_and_counts_the_notice() {
        assert_eq!(FADER_HEIGHT, 144.0);
        assert_eq!(
            STRIP_HEIGHT,
            22.0 + 144.0 + 28.0 + 22.0 + 12.0 + 12.0,
            "name, fader, value, buttons, gaps, padding and frame"
        );
        assert_eq!(STRIP_HEIGHT, 240.0);
        let plain = HEADER_HEIGHT + STRIP_HEIGHT;
        assert_eq!(
            plain,
            30.0 + 240.0,
            "both pickers and the sort button share the header line"
        );
        let notice = tokens::NOTICE_HEIGHT + tokens::GAP;
        for width in [0.0, 436.0, 548.0, 1200.0] {
            assert_eq!(strips_height(false, false, &[], width), plain, "{width}");
            assert_eq!(strips_height(true, false, &[], width), plain + notice);
            assert_eq!(strips_height(false, true, &[], width), plain + notice);
            assert_eq!(strips_height(true, true, &[], width), plain + 2.0 * notice);
        }
        assert_eq!(strip_panel_space(&[], 548.0), 0.0);
        const {
            assert!(
                2.0 * tokens::ICON_BUTTON + STRIP_GAP + 2.0 * (STRIP_PADDING + STRIP_FRAME)
                    <= STRIP_WIDTH
            )
        };
    }

    #[test]
    fn every_strip_has_one_button_line_and_the_mic_listens_in_the_select_place() {
        use StripButton::*;
        assert_eq!(
            strip_buttons(StripKind::App { controllable: true }),
            [Mute, Select]
        );
        assert_eq!(
            strip_buttons(StripKind::App {
                controllable: false
            }),
            [Mute],
            "no select button where it cannot be selected"
        );
        assert_eq!(strip_buttons(StripKind::Speakers), [Mute, Select]);
        assert_eq!(
            strip_buttons(StripKind::Mic { listen: true }),
            [Mute, Listen]
        );
        assert_eq!(strip_buttons(StripKind::Mic { listen: false }), [Mute]);
        for kind in [
            StripKind::App { controllable: true },
            StripKind::App {
                controllable: false,
            },
            StripKind::Speakers,
            StripKind::Mic { listen: true },
            StripKind::Mic { listen: false },
        ] {
            assert!(!strip_buttons(kind).is_empty() && strip_buttons(kind).len() <= 2);
            assert_eq!(strip_buttons(kind)[0], Mute, "{kind:?}");
        }
    }

    #[test]
    fn the_select_tooltip_says_what_a_click_does() {
        assert_eq!(strip_select_tooltip(false, &[]), "Select this strip");
        assert_eq!(strip_select_tooltip(true, &[]), "Clear the selection");
        let changes = ["Balance: L 1".to_string(), "Equalizer: Rock".to_string()];
        assert_eq!(
            strip_select_tooltip(false, &changes[..1]),
            "Select this strip\nBalance: L 1"
        );
        assert_eq!(
            strip_select_tooltip(true, &changes),
            "Clear the selection\nBalance: L 1\nEqualizer: Rock"
        );
    }

    #[test]
    fn the_panels_changes_are_the_ones_off_neutral_in_the_panels_order() {
        let presets = Presets::default();
        let mut app = app("Music", Some("com.apple.Music"));
        app.equalizer = EqPreset::Rock.into();
        let own = |connected| crate::service::AppOutput {
            uid: "hdmi".into(),
            name: "HDMI".into(),
            connected,
        };
        let device = "Plays on HDMI";
        for (output, balance, equalized, expected) in [
            (None, 0, false, vec![]),
            (None, 0, true, vec!["Equalizer: Rock"]),
            (None, -1, false, vec!["Balance: L 1"]),
            (None, 1, false, vec!["Balance: R 1"]),
            (Some(true), 0, false, vec![device]),
            (Some(false), 0, false, vec![]),
            (
                Some(true),
                -30,
                true,
                vec![device, "Balance: L 30", "Equalizer: Rock"],
            ),
        ] {
            app.output = output.map(own);
            app.balance = balance;
            for (volume, muted) in [(100, false), (40, false), (100, true)] {
                (app.volume, app.muted) = (volume, muted);
                let changes = app_panel_changes(&app, equalized, &presets);
                assert_eq!(changes, expected, "{volume} {muted}");
            }
            let failed = AudioApp {
                tap_error: Some(TapError::ProcessesGone),
                ..app.clone()
            };
            let changes = app_panel_changes(&failed, false, &presets);
            assert_eq!(
                changes,
                Vec::<String>::new(),
                "a failed tap changes nothing"
            );
        }
        let rock = EqPreset::Rock.into();
        for (balance, equalized, expected) in [
            (None, false, vec![]),
            (Some(0), false, vec![]),
            (Some(-1), false, vec!["Balance: L 1"]),
            (None, true, vec!["Equalizer for all apps: Rock"]),
            (
                Some(100),
                true,
                vec!["Balance: R 100", "Equalizer for all apps: Rock"],
            ),
        ] {
            let changes = speakers_panel_changes(balance, rock, equalized, &presets);
            assert_eq!(changes, expected, "{balance:?} {equalized}");
        }
    }

    #[test]
    fn above_the_strips_no_device_row_stays() {
        let all = master_rows(
            &toolcrab_platform::Capabilities::ALL,
            true,
            true,
            true,
            true,
        );
        let above = all.above_strips();
        assert!(!above.any(), "the input picker moves into the header");
        assert_eq!(
            MasterRows {
                speakers: true,
                input_picker: true,
                mic: true,
                ..above
            },
            all,
            "the meters and the listening button are kept for the strips"
        );
        assert_eq!(master_rows_space(above), 0.0);
        assert_eq!(master_rows_space(MasterRows::default().above_strips()), 0.0);
    }

    fn playing(mut app: AudioApp) -> AudioApp {
        app.playback = Some(crate::service::Playback {
            player: "player".into(),
            status: toolcrab_platform::PlaybackStatus::Playing,
            playing: true,
        });
        app
    }

    #[test]
    fn an_app_panel_offers_what_its_row_offers() {
        let music = app("Music", Some("com.apple.Music"));
        assert_eq!(
            app_panel_subject(&playing(music.clone()), ALL_SLOTS, SLIDERS),
            PanelSubject::App {
                playback: true,
                output: true,
                balance: true,
                equalizer: SLIDERS
            },
            "everything offered"
        );
        assert_eq!(
            app_panel_subject(&music, ALL_SLOTS, None),
            PanelSubject::App {
                playback: false,
                output: true,
                balance: true,
                equalizer: None
            },
            "no player: no play button; no equalizer here"
        );
        assert_eq!(
            app_panel_subject(&playing(music.clone()), NO_SLOTS, None),
            PanelSubject::App {
                playback: false,
                output: false,
                balance: true,
                equalizer: None
            },
            "an OS without per-app play and output"
        );
        let mut locked = playing(music.clone());
        locked.controllable = false;
        assert_eq!(
            app_panel_subject(&locked, ALL_SLOTS, None),
            PanelSubject::App {
                playback: true,
                output: false,
                balance: false,
                equalizer: None
            },
            "not controllable: no balance and no output, play stays as on its row"
        );
        assert!(!app_output_offered(&app("Tool", None), true), "no app id");
        assert!(app_output_offered(&music, true));
        assert!(!app_output_offered(&music, false));
    }

    #[test]
    fn the_panel_shows_the_title_the_fixed_line_then_the_offered_ones() {
        use PanelLine::*;
        assert!(
            strip_panel(None, 0).is_empty(),
            "nothing selected: no panel"
        );
        let app = |playback, output, balance, equalizer| {
            strip_panel(
                Some(PanelSubject::App {
                    playback,
                    output,
                    balance,
                    equalizer,
                }),
                0,
            )
        };
        assert_eq!(
            app(true, true, true, SLIDERS),
            [
                Title,
                AppButtons {
                    playback: true,
                    output: true
                },
                Balance,
                Equalizer(EqMode::Sliders, app_eq_cells(0))
            ]
        );
        assert_eq!(
            app(false, false, false, None),
            [
                Title,
                AppButtons {
                    playback: false,
                    output: false
                }
            ],
            "the reset always stays"
        );
        assert_eq!(
            app(false, true, false, Some(EqMode::Points)),
            [
                Title,
                AppButtons {
                    playback: false,
                    output: true
                },
                Equalizer(EqMode::Points, app_eq_cells(0))
            ],
            "no balance: the equalizer moves up"
        );
        let speakers_of = |balance, equalizer, master_off| {
            strip_panel(
                Some(PanelSubject::Speakers {
                    balance,
                    equalizer,
                    master_off,
                }),
                0,
            )
        };
        let speakers = |balance, equalizer| speakers_of(balance, equalizer, false);
        assert_eq!(
            speakers(true, SLIDERS),
            [
                Title,
                OutputPicker,
                Balance,
                Equalizer(EqMode::Sliders, master_eq_cells(0))
            ]
        );
        assert_eq!(
            speakers(false, Some(EqMode::Points)),
            [
                Title,
                OutputPicker,
                Equalizer(EqMode::Points, master_eq_cells(0))
            ]
        );
        assert_eq!(speakers(true, None), [Title, OutputPicker, Balance]);
        assert_eq!(speakers(false, None), [Title, OutputPicker]);
        assert_eq!(
            speakers_of(true, None, true),
            [Title, OutputPicker, Balance, MasterOff],
            "in the equalizer's place"
        );
        assert_eq!(
            speakers_of(false, None, true),
            [Title, OutputPicker, MasterOff]
        );
    }

    #[test]
    fn the_panel_height_is_its_lines_at_every_width() {
        use PanelLine::*;
        let island = 436.0;
        let window = tokens::WINDOW_WIDTH - tokens::WINDOW_SIDEBAR - 2.0 * tokens::WINDOW_PADDING;
        let wide = 1200.0;
        let frame = |lines: f32| tokens::GAP + tokens::DIVIDER + lines * PANEL_GAP;
        let eq = |chip_lines: f32| {
            (1.0 + chip_lines) * (BALANCE_ROW_HEIGHT + ROW_PART_GAP) + EQ_SLIDERS_HEIGHT
        };
        let fixed = |playback, output| AppButtons { playback, output };
        for width in [island, window, wide] {
            assert_eq!(strip_panel_space(&[], width), 0.0, "{width}: no panel");
            assert_eq!(
                strip_panel_space(&[Title, fixed(false, false)], width),
                frame(2.0) + 2.0 * tokens::ICON_BUTTON,
                "{width}: an app with only the reset"
            );
            assert_eq!(
                strip_panel_space(&[Title, fixed(true, true), Balance], width),
                frame(3.0) + 2.0 * tokens::ICON_BUTTON + BALANCE_ROW_HEIGHT,
                "{width}: the buttons on one line, the balance under them"
            );
            assert_eq!(
                strip_panel_space(&[Title, OutputPicker, Balance], width),
                frame(3.0) + 2.0 * tokens::ICON_BUTTON + BALANCE_ROW_HEIGHT,
                "{width}: the speakers without an equalizer"
            );
            assert_eq!(
                strip_panel_space(&[Title, OutputPicker, Balance, MasterOff], width),
                frame(4.0) + 2.0 * tokens::ICON_BUTTON + BALANCE_ROW_HEIGHT + 32.0,
                "{width}: two text lines say that the master is off"
            );
            for cells in [app_eq_cells(0), master_eq_cells(0)] {
                for mode in EqMode::ALL {
                    assert_eq!(
                        panel_line_height(Equalizer(mode, cells), width),
                        switched_equalizer_row_height(mode, cells, width),
                        "{width}, {cells}, {mode:?}: the block as drawn"
                    );
                }
            }
        }
        let full_app = [
            Title,
            fixed(true, true),
            Balance,
            Equalizer(EqMode::Sliders, app_eq_cells(0)),
        ];
        let full_speakers = [
            Title,
            OutputPicker,
            Balance,
            Equalizer(EqMode::Sliders, master_eq_cells(0)),
        ];
        for (width, app_lines, master_lines) in
            [(island, 3.0, 3.0), (window, 3.0, 3.0), (wide, 2.0, 2.0)]
        {
            let base = frame(4.0) + 2.0 * tokens::ICON_BUTTON + BALANCE_ROW_HEIGHT;
            assert_eq!(
                strip_panel_space(&full_app, width),
                base + eq(app_lines),
                "{width}"
            );
            assert_eq!(
                strip_panel_space(&full_speakers, width),
                base + eq(master_lines),
                "{width}"
            );
        }
        assert!(
            strip_panel_space(&full_app, island) > strip_panel_space(&full_app, wide),
            "narrower: more chip lines"
        );
    }

    #[test]
    fn the_panel_content_stops_at_its_cap() {
        assert_eq!(panel_content_width(436.0), 436.0);
        assert_eq!(panel_content_width(719.0), 719.0);
        assert_eq!(panel_content_width(PANEL_MAX_WIDTH), 720.0);
        assert_eq!(panel_content_width(721.0), 720.0);
        assert_eq!(panel_content_width(2000.0), 720.0);
        assert_eq!(panel_content_width(0.0), 0.0);
    }

    #[test]
    fn the_panel_height_counts_the_chip_lines_drawn_at_the_capped_width() {
        use PanelLine::*;
        let app = [
            Title,
            AppButtons {
                playback: true,
                output: true,
            },
            Balance,
            Equalizer(EqMode::Sliders, app_eq_cells(0)),
        ];
        let speakers = [
            Title,
            OutputPicker,
            Balance,
            Equalizer(EqMode::Sliders, master_eq_cells(0)),
        ];
        let base = tokens::GAP
            + tokens::DIVIDER
            + 4.0 * PANEL_GAP
            + 2.0 * tokens::ICON_BUTTON
            + BALANCE_ROW_HEIGHT;
        let eq =
            |lines: f32| (1.0 + lines) * (BALANCE_ROW_HEIGHT + ROW_PART_GAP) + EQ_SLIDERS_HEIGHT;
        for (width, app_lines, speakers_lines) in [
            (436.0, 3.0, 3.0),
            (548.0, 3.0, 3.0),
            (720.0, 2.0, 2.0),
            (721.0, 2.0, 2.0),
            (2000.0, 2.0, 2.0),
        ] {
            assert_eq!(
                strip_panel_space(&app, width),
                base + eq(app_lines),
                "{width}: app"
            );
            assert_eq!(
                strip_panel_space(&speakers, width),
                base + eq(speakers_lines),
                "{width}: speakers"
            );
            let drawn = panel_content_width(width);
            assert_eq!(
                strip_panel_space(&app, width),
                base + switched_equalizer_row_height(EqMode::Sliders, app_eq_cells(0), drawn),
                "{width}: the block as drawn"
            );
        }
        assert_eq!(
            strip_panel_space(&app, 2000.0),
            strip_panel_space(&app, PANEL_MAX_WIDTH)
        );
    }

    #[test]
    fn selecting_a_strip_scrolls_to_its_panel_only_with_the_setting_on_and_a_strip_shown() {
        assert!(scrolls_to_panel(true, true));
        assert!(
            !scrolls_to_panel(true, false),
            "a cleared selection has no panel"
        );
        assert!(!scrolls_to_panel(false, true), "off: never");
        assert!(!scrolls_to_panel(false, false));
    }

    #[test]
    fn the_strips_height_adds_the_panel_at_the_island_and_window_widths() {
        use PanelLine::*;
        let plain = HEADER_HEIGHT + STRIP_HEIGHT;
        let full_app = [
            Title,
            AppButtons {
                playback: true,
                output: true,
            },
            Balance,
            Equalizer(EqMode::Sliders, app_eq_cells(0)),
        ];
        let small = [
            Title,
            AppButtons {
                playback: false,
                output: false,
            },
        ];
        for width in [436.0, 548.0] {
            for panel in [&small[..], &full_app[..]] {
                assert_eq!(
                    strips_height(false, false, panel, width),
                    plain + strip_panel_space(panel, width),
                    "{width}: {panel:?}"
                );
            }
            assert_eq!(
                strips_height(true, true, &full_app, width),
                plain
                    + 2.0 * (tokens::NOTICE_HEIGHT + tokens::GAP)
                    + strip_panel_space(&full_app, width),
                "{width}: both notices and the panel"
            );
        }
        assert!(
            strips_height(false, false, &full_app, 436.0)
                >= strips_height(false, false, &full_app, 548.0),
            "the island never asks for less than the window"
        );
        assert_eq!(
            strips_height(false, false, &small, 436.0) - plain,
            tokens::GAP + tokens::DIVIDER + 2.0 * PANEL_GAP + 2.0 * tokens::ICON_BUTTON,
            "the smallest panel: the gap, its line, two lines and their gaps"
        );
    }

    #[test]
    fn the_band_sliders_serve_the_selected_strip_in_strips_and_the_open_row_in_rows() {
        let app_eq = ExtraRow::App("music".into(), AppExtra::Equalizer);
        let app_balance = ExtraRow::App("music".into(), AppExtra::Balance);
        assert_eq!(
            eq_target(false, Some("chat"), Some(&app_eq)),
            Some(EqTarget::App("music".into()))
        );
        assert_eq!(
            eq_target(false, None, Some(&ExtraRow::MasterEqualizer)),
            Some(EqTarget::Master)
        );
        assert_eq!(eq_target(false, Some("chat"), Some(&app_balance)), None);
        assert_eq!(eq_target(false, Some(SPEAKERS_STRIP), None), None);
        for open in [
            None,
            Some(&app_eq),
            Some(&app_balance),
            Some(&ExtraRow::MasterEqualizer),
            Some(&ExtraRow::DeviceBalance),
        ] {
            assert_eq!(
                eq_target(true, Some("chat"), open),
                Some(EqTarget::App("chat".into())),
                "{open:?}"
            );
            assert_eq!(
                eq_target(true, Some(SPEAKERS_STRIP), open),
                Some(EqTarget::Master),
                "{open:?}"
            );
            assert_eq!(
                eq_target(true, None, open),
                None,
                "{open:?}: nothing selected"
            );
        }
    }

    #[test]
    fn the_ease_starts_still_ends_at_one_and_slows_down() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert!(
            (ease_out(0.5) - 0.875).abs() < 1e-6,
            "most of the way at half time"
        );
        assert!(ease_out(0.25) - ease_out(0.0) > ease_out(1.0) - ease_out(0.75));
        assert_eq!(ease_out(-1.0), 0.0, "before the start");
        assert_eq!(ease_out(2.0), 1.0, "past the end");
        assert_eq!(ease_out(f32::NAN), 1.0);
    }

    #[test]
    fn a_glide_runs_from_its_start_to_its_end_and_stays_there() {
        let start = Instant::now();
        let glide = Glide {
            from: 100.0,
            to: 300.0,
            start,
        };
        assert_eq!(glide.at(start), 100.0);
        assert!(!glide.done(start));
        let middle = glide.at(start + PANEL_GLIDE / 2);
        assert!((middle - 275.0).abs() < 0.01, "{middle}");
        assert_eq!(glide.at(start + PANEL_GLIDE), 300.0);
        assert!(glide.done(start + PANEL_GLIDE));
        assert_eq!(glide.at(start + PANEL_GLIDE * 3), 300.0, "past the end");
        let up = Glide {
            from: 300.0,
            to: 100.0,
            start,
        };
        assert!(up.at(start + PANEL_GLIDE / 2) < 200.0, "upwards too");
        let still = Glide {
            from: 50.0,
            to: 50.0,
            start,
        };
        assert_eq!(still.at(start + PANEL_GLIDE / 3), 50.0, "zero distance");
    }

    #[test]
    fn the_panel_target_moves_as_little_as_it_can() {
        assert_eq!(
            panel_scroll_target(0.0, 300.0, 100.0, 200.0, 500.0),
            200.0,
            "below: its bottom at the view's bottom"
        );
        assert_eq!(
            panel_scroll_target(150.0, 300.0, 50.0, 200.0, 500.0),
            150.0,
            "already shown: no move"
        );
        assert_eq!(
            panel_scroll_target(100.0, 100.0, 200.0, 200.0, 500.0),
            100.0,
            "exactly filling the view"
        );
        assert_eq!(
            panel_scroll_target(400.0, 300.0, 50.0, 200.0, 500.0),
            300.0,
            "above: its top at the view's top"
        );
        assert_eq!(
            panel_scroll_target(0.0, 300.0, 400.0, 200.0, 500.0),
            300.0,
            "taller than the view: its top"
        );
        assert_eq!(
            panel_scroll_target(0.0, 300.0, 400.0, 200.0, 250.0),
            250.0,
            "clamped to the scroll range"
        );
        assert_eq!(
            panel_scroll_target(0.0, 300.0, 100.0, 200.0, 0.0),
            0.0,
            "a page that does not scroll"
        );
        assert_eq!(panel_scroll_target(0.0, -5.0, 10.0, 200.0, 500.0), 0.0);
    }

    #[test]
    fn a_dragged_strip_scrolls_the_strips_only_near_their_ends() {
        let width = 400.0;
        assert_eq!(drag_edge_speed(200.0, width), 0.0, "middle");
        assert_eq!(
            drag_edge_speed(DRAG_EDGE, width),
            0.0,
            "the left band's inner edge"
        );
        assert_eq!(drag_edge_speed(width - DRAG_EDGE, width), 0.0);
        assert_eq!(drag_edge_speed(0.0, width), -DRAG_EDGE_SPEED, "left end");
        assert_eq!(drag_edge_speed(width, width), DRAG_EDGE_SPEED, "right end");
        assert_eq!(
            drag_edge_speed(-80.0, width),
            -DRAG_EDGE_SPEED,
            "past the left"
        );
        assert_eq!(
            drag_edge_speed(width + 80.0, width),
            DRAG_EDGE_SPEED,
            "past the right"
        );
        let half = drag_edge_speed(DRAG_EDGE / 2.0, width);
        assert!((half + DRAG_EDGE_SPEED / 2.0).abs() < 1e-4, "{half}");
        assert!(drag_edge_speed(width - 5.0, width) > drag_edge_speed(width - 30.0, width));
        let narrow = drag_edge_speed(30.0, 60.0);
        assert_eq!(narrow, 0.0, "narrow strips: the bands meet in the middle");
        assert!(drag_edge_speed(10.0, 60.0) < 0.0);
        assert_eq!(drag_edge_speed(10.0, 0.0), 0.0, "not laid out");
        assert_eq!(drag_edge_speed(f32::NAN, width), 0.0);
    }

    #[test]
    fn the_edge_scroll_stays_within_the_strips() {
        assert_eq!(edge_scrolled(100.0, 12.0, 300.0), 112.0);
        assert_eq!(edge_scrolled(100.0, -12.0, 300.0), 88.0);
        assert_eq!(edge_scrolled(5.0, -12.0, 300.0), 0.0, "at the start");
        assert_eq!(edge_scrolled(295.0, 12.0, 300.0), 300.0, "at the end");
        assert_eq!(edge_scrolled(0.0, 12.0, 0.0), 0.0, "nothing to scroll");
        assert_eq!(edge_scrolled(0.0, 12.0, -3.0), 0.0);
    }

    #[test]
    fn reset_has_work_in_the_graph_while_an_own_point_plays() {
        use crate::service::points::tests::points;
        let setting = |set| EqSetting {
            points: set,
            ..EqSetting::default().with_choice(EqChoice::Points)
        };
        let enabled = |setting| {
            let shown = EqShown::of_master(setting);
            EqMode::ALL.map(|mode| shown.reset_enabled(mode))
        };
        assert_eq!(enabled(setting(points(&[(500.0, 3.0)]))), [false, true]);
        assert_eq!(enabled(setting(points(&[(500.0, 0.0)]))), [false, true]);
        assert_eq!(enabled(setting(points(&[]))), [false, false]);
        let kept = setting(points(&[(500.0, 3.0)]));
        let rock = kept.with_choice(EqPreset::Rock);
        assert_eq!(enabled(rock), [false, false], "a preset plays");
        let custom = EqSetting::default().with_curve([1; BANDS]);
        assert_eq!(enabled(custom), [true, false]);
        let follower = EqShown {
            own: None,
            ..EqShown::of_master(kept)
        };
        assert!(
            !follower.reset_enabled(EqMode::Points),
            "the master's points"
        );
    }

    #[test]
    fn a_lost_equalizer_names_why_in_every_language_and_leaves_the_volume_alone() {
        let at = |volume: u16, why: BoostProblem| AudioApp {
            volume,
            boost_problem: Some(ReplayProblem {
                lost: Lost::Equalizer,
                why,
            }),
            ..app("Edge", Some("exe:c:/edge.exe"))
        };
        let cases = [
            (BoostProblem::Helper, "helper", "a helper process"),
            (BoostProblem::SeveralDevices, "devices", "several devices"),
            (
                BoostProblem::StartedToolcrab,
                "toolcrab",
                "Toolcrab was started from it",
            ),
            (
                BoostProblem::CaptureFailed,
                "capture",
                "the system stopped the copy",
            ),
        ];
        for (why, key, words) in cases {
            for volume in [80, 100, 101] {
                let reason = reason_label(&at(volume, why)).unwrap();
                assert!(
                    reason.starts_with("The equalizer cannot play for this app"),
                    "{reason}"
                );
                assert!(reason.contains(words), "{reason}");
                assert!(!reason.contains('%'), "{reason}");
            }
            let key = format!("audio.reason.equalizer.{key}");
            let english = i18n::text_in("en", &key, &[]);
            for locale in i18n::available() {
                let text = i18n::text_in(locale, &key, &[]);
                assert!(!text.contains(&key), "{locale}: {text}");
                assert!(!text.contains('%'), "{locale}: {text}");
                assert_eq!(text == english, locale == "en", "{locale}: {text}");
            }
        }
        for (volume, lost) in [(80, false), (100, false), (101, true), (150, true)] {
            let app = at(volume, BoostProblem::Helper);
            assert_eq!(boost_lost(&app), lost, "{volume}");
            assert!(!shows_boost(&app), "{volume}");
        }
        assert!(!boost_lost(&AudioApp {
            volume: 150,
            ..app("Edge", None)
        }));
        let failed = AudioApp {
            tap_error: Some(TapError::ProcessesGone),
            ..at(80, BoostProblem::Helper)
        };
        assert_eq!(
            reason_label(&failed).unwrap(),
            "The app's audio processes are gone.",
            "a failed tap comes first"
        );
    }

    /// The user's presets "P1", "P2" and so on, every second one with points.
    fn presets(count: usize) -> Presets {
        use crate::service::SavedCurve;
        use crate::service::points::tests::points;
        let mut presets = Presets::default();
        for at in 1..=count {
            let curve = if at % 2 == 0 {
                SavedCurve::Points(points(&[(1000.0, at as f32)]))
            } else {
                SavedCurve::Bands([at as i8; BANDS])
            };
            presets.save(&format!("P{at}"), curve, &[]).unwrap();
        }
        presets
    }

    #[test]
    fn the_users_presets_are_chips_after_custom_in_the_order_they_were_made() {
        let built_in = [
            "flat",
            "rock",
            "pop",
            "jazz",
            "classical",
            "bass_boost",
            "treble_boost",
            "vocal",
            "custom",
        ];
        for count in [0, 1, 12] {
            let mut presets = presets(count);
            if count > 0 {
                presets.rename(1, "Zoo", &[]).unwrap();
            }
            let saved: Vec<String> = (1..=count).map(|id| format!("saved-{id}")).collect();
            let wanted: Vec<&str> = built_in
                .into_iter()
                .chain(saved.iter().map(String::as_str))
                .collect();
            let others = if count == 0 { 2 } else { 3 };
            for mode in EqMode::ALL {
                let ids = |shown: EqShown| -> Vec<String> {
                    let chips = shown.chips(mode, &presets).into_iter();
                    chips.map(|(chip, _)| chip.id()).collect()
                };
                let master = EqShown::of_master(EqSetting::default());
                assert_eq!(ids(master), wanted);
                assert_eq!(master.cells(count), wanted.len() + others, "{count}");
                let app = EqShown::of_app(&app("A", Some("a")));
                assert_eq!(ids(app)[0], "default");
                assert_eq!(ids(app)[1..], wanted);
                assert_eq!(app.cells(count), wanted.len() + 1 + others);
            }
        }
    }

    #[test]
    fn a_users_preset_lights_its_own_chip_only_also_with_an_earlier_curve() {
        use crate::service::SavedCurve;
        let mut presets = presets(3);
        let old = presets.get(2).unwrap().saved();
        presets.replace(2, SavedCurve::Bands([7; BANDS])).unwrap();
        let lit = |choice: EqChoice, mode| -> Vec<String> {
            let shown = EqShown::of_master(EqSetting::default().with_choice(choice));
            let chips = shown.chips(mode, &presets).into_iter();
            chips
                .filter(|(_, on)| *on)
                .map(|(chip, _)| chip.id())
                .collect()
        };
        for mode in EqMode::ALL {
            for id in 1..=3 {
                let now = presets.get(id).unwrap().saved();
                assert_eq!(lit(now.into(), mode), [format!("saved-{id}")]);
            }
            assert_eq!(lit(old.into(), mode), ["saved-2"]);
            assert_eq!(lit(mode.own_choice(), mode), ["custom"]);
        }
    }

    #[test]
    fn a_users_preset_has_its_whole_name_on_the_chip_and_in_every_tooltip() {
        use crate::service::{MAX_NAME_CHARS, SavedCurve};
        let long = "Evening headphones quiet";
        assert_eq!(long.chars().count(), MAX_NAME_CHARS);
        let mut presets = Presets::default();
        for name in ["N", long] {
            let saved = presets.save(name, SavedCurve::Bands([1; BANDS]), &[]);
            let choice: EqChoice = saved.unwrap().into();
            let chip = EqChip::Choice(choice);
            assert_eq!(chip.label(&presets), name);
            assert_eq!(chip.name_tooltip(&presets).as_deref(), Some(name));
            assert_eq!(chip.description(), None, "its name is not read twice");
            let mut follower = app("A", Some("a"));
            follower.equalizer = choice;
            assert_eq!(follower.equalizer_own, None);
            assert_eq!(
                row_equalizer_tooltip(&follower, &presets),
                format!("Equalizer: {name}")
            );
            assert_eq!(
                master_equalizer_tooltip(choice, &presets),
                format!("Equalizer for all apps: {name}")
            );
        }
        let first = EqChip::Choice(presets.get(1).unwrap().saved().into());
        presets.rename(1, "Night", &[]).unwrap();
        assert_eq!(first.label(&presets), "Night");
        presets.remove(1);
        assert_eq!(first.label(&presets), "Custom", "what its users keep");
    }

    #[test]
    fn a_remembered_chip_has_the_curve_of_now_and_is_gone_with_its_preset() {
        use crate::service::SavedCurve;
        let mut presets = presets(2);
        let chip = |presets: &Presets| EqChip::Choice(presets.get(1).unwrap().saved().into());
        let before = chip(&presets);
        assert_eq!(before.current(&presets), Some(before));
        presets.replace(1, SavedCurve::Bands([9; BANDS])).unwrap();
        assert_ne!(chip(&presets), before);
        assert_eq!(before.current(&presets), Some(chip(&presets)));
        presets.remove(1);
        assert_eq!(before.current(&presets), None);
        for chip in [EqChip::Default, EqChip::Choice(EqPreset::Rock.into())] {
            assert_eq!(chip.current(&presets), Some(chip));
        }
    }
}
