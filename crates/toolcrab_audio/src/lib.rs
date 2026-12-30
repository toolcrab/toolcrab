//! Per-app audio feature: lists the apps that use audio and sets their volume, mute and balance
//! through [`toolcrab_platform`] on macOS, Linux and Windows; an app's output device and the
//! per-app and master equalizers only where the system offers them
//! ([`toolcrab_platform::Capabilities::app_output`],
//! [`toolcrab_platform::Capabilities::app_equalizer`]). [`service`] holds the logic (no gpui);
//! [`commands`] the `audio.*` commands; [`ui`] the mixer as rows or strips (the tray panel always
//! shows rows).

mod commands;
pub mod service;
pub mod ui;

use std::sync::Arc;

use anyhow::Result;
use serde_json::{Value, json};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Feature};

pub use commands::{
    APP_OUTPUT, BALANCE, DEVICE_BALANCE, EQUALIZER, LIST, MASTER_EQUALIZER, MIC_MUTE, MUTE,
    MUTE_ALL, OUTPUTS, PRESET_DELETE, PRESET_RENAME, PRESET_SAVE, PRESETS, RESET, SET, SET_OUTPUT,
    STATUS, transport_name,
};
use commands::{check_band, curve_of, require_equalizer, require_master, volume_change};
use service::{
    Apply, AudioApp, AudioService, Change, EqChoice, EqPoints, EqSetting, Level, OwnerLookup,
    Preset, PresetChangeError, PresetSource, PresetUse, Presets, Shared, VolumeStore, volume_reset,
};

/// How the mixer orders its rows (`[audio] sort`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortMode {
    /// Sorted once when the mixer opens, then fixed until the popover closes.
    #[default]
    Fixed,
    /// Playing apps first, then changed or muted ones, kept calm (see [`ui::logic::MixerOrder`]).
    ActiveFirst,
}

impl SortMode {
    /// The word in the config file.
    pub fn as_config(self) -> &'static str {
        match self {
            SortMode::Fixed => "fixed",
            SortMode::ActiveFirst => "active_first",
        }
    }

    /// Reads the config word; anything unknown is the default.
    pub fn from_config(word: &str) -> SortMode {
        match word {
            "active_first" => SortMode::ActiveFirst,
            _ => SortMode::Fixed,
        }
    }
}

/// How the mixer shows its apps (`[audio] layout`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MixerLayout {
    /// One horizontal row per app.
    Rows,
    /// Vertical channel strips side by side, like a hardware mixer.
    #[default]
    Strips,
}

impl MixerLayout {
    pub const ALL: [MixerLayout; 2] = [MixerLayout::Rows, MixerLayout::Strips];

    /// The word in the config file.
    pub fn as_config(self) -> &'static str {
        match self {
            MixerLayout::Rows => "rows",
            MixerLayout::Strips => "strips",
        }
    }

    /// Reads the config word; anything unknown is the default.
    pub fn from_config(word: &str) -> MixerLayout {
        match word {
            "rows" => MixerLayout::Rows,
            _ => MixerLayout::Strips,
        }
    }
}

/// The `[audio]` section of the config.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// `"fixed"` or `"active_first"`; see [`AudioSettings::sort_mode`].
    pub sort: String,
    /// The mixer rows in the order the user dragged them (row keys: bundle ids). Empty: the
    /// automatic order. Apps not in the list follow it in the automatic order.
    pub order: Vec<String>,
    /// The sound panel shows the microphone's level (recording it while the panel shows).
    pub listen_mic: bool,
    /// The sound panel's device controls (speakers, input and microphone rows) are open.
    pub device_controls_open: bool,
    /// `"rows"` or `"strips"`; see [`AudioSettings::layout()`].
    pub layout: String,
    /// The key of the strip selected in the strips layout (empty: none).
    pub strip_selected: String,
    /// In the strips layout, selecting a strip scrolls the page down to its panel.
    pub strip_scroll_to_panel: bool,
    /// Call apps (see [`service::Denial::CallApp`]) are controlled like any other app.
    pub allow_call_apps: bool,
    /// An app's volume may go above 100 % where that delays its sound (Windows); see
    /// [`service::max_volume`].
    pub boost_above_100: bool,
    /// The master equalizer plays; off, it is kept in `audio/volumes.json` and apps without
    /// their own equalizer play flat.
    pub master_equalizer_on: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            sort: String::new(),
            order: Vec::new(),
            listen_mic: false,
            device_controls_open: false,
            layout: String::new(),
            strip_selected: String::new(),
            strip_scroll_to_panel: true,
            allow_call_apps: false,
            boost_above_100: false,
            master_equalizer_on: false,
        }
    }
}

impl AudioSettings {
    pub fn sort_mode(&self) -> SortMode {
        SortMode::from_config(&self.sort)
    }

    pub fn layout(&self) -> MixerLayout {
        MixerLayout::from_config(&self.layout)
    }

    /// `strip_selected`, `None` when empty.
    pub fn strip_selected(&self) -> Option<String> {
        (!self.strip_selected.is_empty()).then(|| self.strip_selected.clone())
    }

    /// Writes "off" into `raw` when it lacks `master_equalizer_on`: after a config file that
    /// failed to load the user's word is unknown, and [`turns_master_on`] must not guess it.
    /// Logged when that silences a saved master.
    pub fn fill_unchosen(raw: &mut toolcrab_core::Settings) {
        Self::fill_unchosen_over(raw, || {
            toolcrab_platform::capabilities()
                .offers(Some(toolcrab_platform::Capability::AppEqualizer))
                .then(volume_store)?
                .ok()?
                .peek_master()
        });
    }

    /// [`Self::fill_unchosen`] with the saved master equalizer read by `master` (`None`: none to
    /// play).
    fn fill_unchosen_over(
        raw: &mut toolcrab_core::Settings,
        master: impl FnOnce() -> Option<service::EqSetting>,
    ) {
        if raw.has_key("audio", MASTER_ON_KEY) {
            return;
        }
        if master().is_some_and(|master| !master.curve().is_flat()) {
            log::warn!("{MASTER_SILENCED}");
        }
        raw.set_key_if_missing("audio", MASTER_ON_KEY, false);
    }
}

const MASTER_ON_KEY: &str = "master_equalizer_on";

/// The log line of [`AudioSettings::fill_unchosen`] over a saved master that is not flat.
const MASTER_SILENCED: &str = "the master equalizer was turned off: the config file did not load. \
    Its curve is kept; to turn it on: Settings, Audio, \"Master equalizer\" \
    ([audio] master_equalizer_on)";

/// Whether the master equalizer starts turned on: `settings` never had `master_equalizer_on` and
/// `store` holds a master that is not flat, so it played before the setting existed. The caller
/// saves the answer when true; any saved word then stands.
fn turns_master_on(settings: &toolcrab_core::Settings, store: &VolumeStore) -> bool {
    if settings.has_key("audio", MASTER_ON_KEY) {
        return false;
    }
    match store.load_all() {
        Ok(saved) => !saved.master_equalizer.curve().is_flat(),
        Err(error) => {
            log::warn!("app volumes start empty: {error:#}");
            false
        }
    }
}

fn volume_store() -> Result<VolumeStore> {
    let state = toolcrab_platform::app_dirs()?.state;
    Ok(VolumeStore::new(state.join("audio")))
}

/// The `[audio]` settings for the settings registry, plus the saved volumes, which live in
/// `audio/volumes.json` and change only with their commands.
pub fn settings() -> Vec<SettingSpec> {
    vec![
        SettingSpec::new(
            "audio",
            "sort",
            "Playing apps first",
            Kind::Enum(
                [SortMode::Fixed, SortMode::ActiveFirst]
                    .map(SortMode::as_config)
                    .to_vec(),
            ),
            json!(SortMode::default().as_config()),
            "Mixer order: fixed (kept while it is open) or active_first (playing apps move up).",
        )
        .page("Audio"),
        SettingSpec::new(
            "audio",
            "order",
            "Row order",
            Kind::List { members: None },
            json!([]),
            "The mixer rows by bundle id in your order; empty: the automatic order.",
        )
        .page("Audio"),
        SettingSpec::new(
            "audio",
            "listen_mic",
            "Show the microphone level",
            Kind::Bool,
            json!(false),
            "The sound panel measures the microphone while it is on screen; off: the panel does not listen to it (a dictation still records when you start it).",
        )
        .page("Audio"),
        SettingSpec::new(
            "audio",
            "device_controls_open",
            "Device controls open",
            Kind::Bool,
            json!(false),
            "The sound panel shows the speakers, input and microphone rows; closed: no device \
             level is measured.",
        )
        .elsewhere("the arrow next to the output device in the sound panel"),
        SettingSpec::new(
            "audio",
            "layout",
            "Mixer layout",
            Kind::Enum(MixerLayout::ALL.map(MixerLayout::as_config).to_vec()),
            json!(MixerLayout::default().as_config()),
            "How the mixer shows the apps in the island and the main window: rows (one line per \
             app) or strips (vertical faders side by side). The menu-bar (tray) panel always \
             shows rows.",
        )
        .page("Audio"),
        SettingSpec::new(
            "audio",
            "strip_selected",
            "Selected strip",
            Kind::Text { check: None },
            json!(""),
            "The strip selected in the strips layout: an app's id, or @speakers; empty: none.",
        )
        .elsewhere("the select button of a strip in the sound panel"),
        SettingSpec::new(
            "audio",
            "strip_scroll_to_panel",
            "Scroll to the strip's panel when a strip is selected",
            Kind::Bool,
            json!(true),
            "In the strips layout, selecting a strip scrolls down to its panel with the balance \
             and the equalizer; off: the view stays where it is.",
        )
        .page("Audio"),
        SettingSpec::new(
            "audio",
            "allow_call_apps",
            "Allow volume control for call apps",
            Kind::Bool,
            json!(false),
            "Zoom, Teams, FaceTime and other call apps can be controlled like any app and are \
             lowered while a dictation records; this can break echo cancellation in calls. Off: \
             they are never touched.",
        )
        .page("Audio"),
        SettingSpec::new(
            "audio",
            "boost_above_100",
            "Allow volume above 100 %",
            Kind::Bool,
            json!(false),
            "An app can be made up to twice as loud. Its sound then comes about 20–40 ms late \
             (lip sync drifts in videos; you feel it in games and calls), the Windows volume \
             mixer shows it at almost 0 %, and if Toolcrab stops unexpectedly the app stays \
             quiet until Toolcrab starts again. Apps at 100 % or below are not affected. Off: \
             at most 100 %.",
        )
        .page("Audio"),
        SettingSpec::new(
            "audio",
            MASTER_ON_KEY,
            "Master equalizer",
            Kind::Bool,
            json!(false),
            "One equalizer for every app without its own (audio.master_equalizer). While it is \
             not flat, Toolcrab captures their sound and plays it again: a short delay is \
             possible and the sound can crackle under heavy load; on Windows the delay is 20–40 \
             ms and the Windows volume mixer shows these apps at about 0 %. Call apps usually stay \
             as they are, and on macOS so do apps that choose their own output device. Off: the \
             curve is kept but not played.",
        )
        .page("Audio"),
        SettingSpec::new(
            "audio",
            "volumes",
            "Saved volumes",
            Kind::Table { command: SET },
            Value::Null,
            "Remembered app volumes, balances and equalizers (in audio/volumes.json); see audio.list, \
             change them with audio.set, audio.balance, audio.equalizer and audio.reset.",
        )
        .page("Audio"),
    ]
}

/// The [`Feature`] that runs an [`AudioService`] while enabled. Constructing it starts nothing.
#[derive(Default)]
pub struct AudioFeature {
    shared: Arc<Shared>,
    service: Option<AudioService>,
    /// Where a recording feature asks for other apps to be lowered; followed while running.
    ducking: Option<toolcrab_core::duck::Ducking>,
    /// Tests use a fake audio source, owner lookup and directory instead of the system ones.
    #[cfg(test)]
    fake: Option<(tests::FakeSource, OwnerLookup, std::path::PathBuf)>,
    #[cfg(test)]
    fake_players: Option<Arc<dyn service::Players>>,
    /// Tests start with what this OS offers replaced (default `tests::native_boost`).
    #[cfg(test)]
    fake_capabilities: Option<service::CapabilitySource>,
}

impl AudioFeature {
    /// Posts the volume notice to `notifier` when the system volume or output mute changes.
    pub fn with_notifier(self, notifier: toolcrab_core::notice::Notifier) -> Self {
        self.shared.set_notifier(notifier);
        self
    }

    /// Lowers other apps while `ducking` holds a level, as long as the feature runs.
    pub fn with_ducking(mut self, ducking: toolcrab_core::duck::Ducking) -> Self {
        self.ducking = Some(ducking);
        self
    }

    /// Has the running service follow the ducking; the level held now arrives at once.
    fn follow_ducking(&self) {
        if let Some(ducking) = &self.ducking {
            let shared = self.shared.clone();
            ducking.connect(Box::new(move |level| shared.duck(level)));
        }
    }

    /// A handle for the UI, valid whether or not the feature runs.
    pub fn audio_handle(&self) -> AudioHandle {
        AudioHandle {
            shared: self.shared.clone(),
        }
    }
}

/// Cheap-to-clone access to the app list, the devices and their settings.
#[derive(Clone)]
pub struct AudioHandle {
    shared: Arc<Shared>,
}

impl AudioHandle {
    /// Every app using audio with its volume state; empty while the feature is stopped.
    pub fn apps(&self) -> Vec<AudioApp> {
        self.shared.apps()
    }

    /// Has the apps' media players read again, at most every [`service::PLAYERS_REFRESH`].
    pub fn refresh_players(&self) {
        self.shared.refresh_players();
    }

    /// Plays or pauses the app's own player without waiting.
    pub fn toggle_playback(&self, playback: &service::Playback) -> Result<(), String> {
        self.shared.toggle_playback(playback)
    }

    /// Calls `callback` after every change of the list or a volume.
    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        self.shared.set_on_change(Arc::new(callback));
    }

    /// Sets an app's volume (0 to [`Self::max_volume`], clamped) without waiting, muting it at 0
    /// and unmuting it above ([`service::mute_at_zero`]).
    pub fn set_volume(&self, bundle_id: &str, volume: i64) -> Result<(), String> {
        self.drag_volume(bundle_id, volume, None)
    }

    /// [`Self::set_volume`] for a step of a slider drag; `start` is the app's
    /// [`Self::volume_level`] when the drag began.
    pub fn drag_volume(
        &self,
        bundle_id: &str,
        volume: i64,
        start: Option<Level>,
    ) -> Result<(), String> {
        let change = volume_change(volume, start, self.shared.max_volume());
        self.change_app(bundle_id, |setting| *setting = setting.changed(change))
    }

    /// Mutes or unmutes an app without waiting. Unmuting at 0 brings back the volume before 0, or
    /// 100 %.
    pub fn set_muted(&self, bundle_id: &str, muted: bool) -> Result<(), String> {
        let change = Change::Mute(muted);
        self.change_app(bundle_id, |setting| *setting = setting.changed(change))
    }

    fn change_app(
        &self,
        bundle_id: &str,
        change: impl FnOnce(&mut service::Setting),
    ) -> Result<(), String> {
        self.shared.update(bundle_id, change, Apply::Async)?;
        Ok(())
    }

    /// Sets an app's balance (-100..=100, snapped to the centre near it) without waiting.
    pub fn set_balance(&self, bundle_id: &str, balance: i64) -> Result<(), String> {
        self.change_app(bundle_id, |setting| {
            *setting = setting.with_balance(balance);
        })
    }

    /// Sets an app's equalizer (a preset, [`EqChoice::Custom`] for its own curve,
    /// [`EqChoice::Points`] for its own points or [`EqChoice::Saved`] for one of the user's own
    /// presets) without waiting. Refused where this system offers no app equalizer and for a
    /// user's preset that is gone; the curve is always the one the list has.
    pub fn set_equalizer(&self, bundle_id: &str, choice: EqChoice) -> Result<(), String> {
        require_equalizer(&self.shared)?;
        self.change_app(bundle_id, |setting| {
            *setting = setting.with_equalizer(choice);
        })
    }

    /// Has an app follow the master equalizer again without waiting; its own custom curve and
    /// points are kept. Refused where this system offers no app equalizer.
    pub fn follow_master_equalizer(&self, bundle_id: &str) -> Result<(), String> {
        require_equalizer(&self.shared)?;
        self.change_app(bundle_id, |setting| *setting = setting.following())
    }

    /// Sets one band (lowest first, below [`toolcrab_platform::equalizer::BANDS`]) of an app's
    /// own curve to `db` (clamped to ±12) and plays that curve, without waiting; the curve starts
    /// as the one that plays (a preset's, or the master's while the app follows). The running tap
    /// takes it at once and the file is saved shortly after, so a slider may call this on every
    /// move. Refused where this system offers no app equalizer.
    pub fn set_equalizer_band(&self, bundle_id: &str, band: usize, db: i64) -> Result<(), String> {
        require_equalizer(&self.shared)?;
        check_band(band)?;
        self.change_app(bundle_id, |setting| {
            *setting = setting.with_equalizer_band(band, db, self.shared.master_played());
        })
    }

    /// Sets an app's whole own curve (exactly [`toolcrab_platform::equalizer::BANDS`] values in dB,
    /// each clamped to ±12) and plays it, without waiting. Refused where this system offers no app
    /// equalizer.
    pub fn set_equalizer_bands(&self, bundle_id: &str, bands: &[i64]) -> Result<(), String> {
        require_equalizer(&self.shared)?;
        let curve = curve_of(bands)?;
        self.change_app(bundle_id, |setting| {
            *setting = setting.with_equalizer_curve(curve);
        })
    }

    /// Sets an app's own points (all of them; each keeps its slot) and plays them, without
    /// waiting; its custom curve stays, and no points at all play flat. The running tap takes
    /// them at once and the file is saved shortly after, so a graph may call this on every move.
    /// Refused where this system offers no app equalizer.
    pub fn set_equalizer_points(&self, bundle_id: &str, points: EqPoints) -> Result<(), String> {
        require_equalizer(&self.shared)?;
        self.change_app(bundle_id, |setting| {
            *setting = setting.with_equalizer_points(points);
        })
    }

    /// An app's own points as stored, also while something else plays; none for an unknown app.
    pub fn kept_equalizer_points(&self, bundle_id: &str) -> EqPoints {
        self.shared.kept_points(bundle_id)
    }

    /// Whether this system offers an equalizer for one app.
    pub fn equalizer_offered(&self) -> bool {
        require_equalizer(&self.shared).is_ok()
    }

    /// What the service offers in this session (in tests, the fake one).
    pub(crate) fn capabilities(&self) -> toolcrab_platform::Capabilities {
        self.shared.capabilities()
    }

    /// The button slots the mixer's app rows have on this system.
    pub(crate) fn row_slots(&self) -> ui::logic::RowSlots {
        ui::logic::RowSlots::of(&self.shared.capabilities())
    }

    /// The master equalizer as saved: its choice, its kept custom curve and points, and what
    /// every following app plays while it is on ([`EqSetting::bands`],
    /// [`EqSetting::playing_points`]).
    pub fn master_equalizer(&self) -> EqSetting {
        self.shared.master_equalizer()
    }

    /// Sets the master equalizer (as [`Self::set_equalizer`]) without waiting. Refused where there
    /// is no app equalizer and while the master is off ([`Self::set_master_equalizer_on`]).
    pub fn set_master_equalizer(&self, choice: EqChoice) -> Result<(), String> {
        self.change_master(|master| master.with_choice(choice))
    }

    /// Sets one band of the master's own curve (as [`Self::set_equalizer_band`]) and plays it; from
    /// a preset the curve starts as the preset's.
    pub fn set_master_equalizer_band(&self, band: usize, db: i64) -> Result<(), String> {
        check_band(band)?;
        self.change_master(|master| master.with_band(band, db))
    }

    /// Sets the master's whole own curve (exactly [`toolcrab_platform::equalizer::BANDS`] values,
    /// each clamped to ±12) and plays it, without waiting.
    pub fn set_master_equalizer_bands(&self, bands: &[i64]) -> Result<(), String> {
        let curve = curve_of(bands)?;
        self.change_master(|master| master.with_curve(curve))
    }

    /// Sets the master's points (as [`Self::set_equalizer_points`]) and plays them in every app
    /// that follows it.
    pub fn set_master_equalizer_points(&self, points: EqPoints) -> Result<(), String> {
        self.change_master(|master| master.with_points(points))
    }

    fn change_master(&self, change: impl FnOnce(EqSetting) -> EqSetting) -> Result<(), String> {
        require_master(&self.shared)?;
        self.shared.set_master_equalizer(change, Apply::Async)?;
        Ok(())
    }

    /// The user's own equalizer presets, in the order they were made.
    pub fn presets(&self) -> Presets {
        self.shared.presets()
    }

    /// The user's own presets with who plays each.
    pub fn preset_uses(&self) -> Vec<PresetUse> {
        self.shared.preset_uses()
    }

    /// Saves what `source` plays as a new preset, which the app or the master then plays,
    /// without waiting. `reserved` are the names it may not take, ignoring case: the ids
    /// commands use and the labels on screen. Refused, as every change of the presets, where
    /// this system offers no app equalizer. A tap that does not start shows up in [`Self::apps`].
    pub fn save_preset(
        &self,
        name: &str,
        source: PresetSource,
        reserved: &[String],
    ) -> Result<Preset, PresetChangeError> {
        self.shared
            .save_preset(name, source, reserved, Apply::Async)
            .map(|saved| saved.preset)
    }

    /// Gives a preset what `source` plays, without waiting: everything that plays the preset
    /// changes at once, and the app or the master of `source` plays it from now on.
    pub fn replace_preset(
        &self,
        id: u32,
        source: PresetSource,
    ) -> Result<Preset, PresetChangeError> {
        self.shared
            .replace_preset(id, source, Apply::Async)
            .map(|saved| saved.preset)
    }

    /// Renames a preset; `reserved` as in [`Self::save_preset`].
    pub fn rename_preset(
        &self,
        id: u32,
        name: &str,
        reserved: &[String],
    ) -> Result<Preset, PresetChangeError> {
        self.shared
            .rename_preset(id, name, reserved, Apply::Async)
            .map(|renamed| renamed.preset)
    }

    /// Deletes a preset; who plays it keeps the sound as its own custom curve or points.
    /// Returns the preset with who played it.
    pub fn delete_preset(&self, id: u32) -> Result<PresetUse, PresetChangeError> {
        self.shared
            .delete_preset(id, Apply::Async)
            .map(|deleted| deleted.used)
    }

    /// The user lets the master equalizer play (off by default).
    pub fn master_equalizer_on(&self) -> bool {
        self.shared.master_on()
    }

    /// Lets the master equalizer play, or not; off, the apps that follow it play flat at once
    /// and the saved master is kept.
    pub fn set_master_equalizer_on(&self, on: bool) {
        self.shared.set_master_on(on);
    }

    /// Whether the master equalizer can be used now: offered here and turned on.
    pub fn master_equalizer_offered(&self) -> bool {
        require_master(&self.shared).is_ok()
    }

    /// Sets one app back to 100 %, unmuted, centred and following the master equalizer, without
    /// waiting. `None` does so for every app and sets the master equalizer to flat; the user's
    /// own presets stay.
    pub fn reset(&self, bundle_id: Option<&str>) -> Result<(), String> {
        self.shared.reset(bundle_id, Apply::Async).map(|_| ())
    }

    /// Sets every app back to 100 %, unmuted and centred without waiting; each keeps its
    /// equalizer choice and the master equalizer stays.
    pub fn reset_volumes(&self) {
        self.shared.reset_volumes(Apply::Async);
    }

    /// Sets an app back to 100 % and unmuted without waiting; its balance and equalizer stay.
    pub fn reset_volume(&self, bundle_id: &str) -> Result<(), String> {
        self.change_app(bundle_id, |setting| {
            *setting = volume_reset(*setting).with_balance(setting.balance.into());
        })
    }

    /// The output devices now and the default one's UID.
    pub fn outputs(&self) -> (Vec<toolcrab_platform::OutputDevice>, Option<String>) {
        (self.shared.outputs(), self.shared.default_output())
    }

    /// Makes `uid` the default output device (the answer arrives with the next update).
    pub fn set_default_output(&self, uid: &str) -> Result<(), String> {
        self.shared.set_default_output(uid, Apply::Async)?;
        Ok(())
    }

    /// Plays `bundle_id` on `uid`, or on the system default with `None`.
    pub fn set_app_output(&self, bundle_id: &str, uid: Option<&str>) -> Result<(), String> {
        self.shared.set_app_output(bundle_id, uid, Apply::Async)?;
        Ok(())
    }

    /// How many apps [`Self::reset_volumes`] would change.
    pub fn saved_count(&self) -> usize {
        self.shared.saved_count()
    }

    /// Keeps passive level meters running for [`service::METER_LEASE`]; call it repeatedly while
    /// the mixer or the media buttons are on screen. Returns at once.
    pub fn keep_metering(&self) {
        self.shared.keep_metering();
    }

    /// Keeps the app meters and the device levels running for [`service::METER_LEASE`]; call it
    /// repeatedly while the sound panel is on screen (only there: it may record the mic).
    pub fn keep_panel(&self) {
        self.shared.keep_panel();
    }

    /// [`Self::keep_panel`] while the panel shows its strips: the device levels run even with the
    /// rows' device controls closed.
    pub fn keep_strips(&self) {
        self.shared.keep_strips();
    }

    /// The user wants the microphone's level in the sound panel (off by default).
    pub fn mic_listening(&self) -> bool {
        self.shared.mic_listening()
    }

    /// Tries the volume taps the audio server refused again each second for `period`, while
    /// the user may be allowing audio capture; see [`Shared::retry_refused_for`].
    pub fn retry_refused_for(&self, period: std::time::Duration) {
        self.shared.retry_refused_for(period);
    }

    /// Turns the microphone's level on or off.
    pub fn set_mic_listening(&self, on: bool) {
        self.shared.set_mic_listening(on);
    }

    /// The sound panel's device controls are open (closed by default).
    pub fn device_controls_open(&self) -> bool {
        self.shared.device_controls_open()
    }

    /// Opens or closes the device controls; closed, no device level runs (not even the mic) unless
    /// the strips show.
    pub fn set_device_controls_open(&self, open: bool) {
        self.shared.set_device_controls_open(open);
    }

    /// The highest volume the mixer offers now: 200, or 100 where the boost is missing or
    /// waits for its switch.
    pub fn max_volume(&self) -> u16 {
        self.shared.max_volume()
    }

    /// A volume above 100 % is allowed where it needs the switch (off by default).
    pub fn boost_allowed(&self) -> bool {
        self.shared.boost_allowed()
    }

    /// Allows a volume above 100 %, or not; off, louder apps play at 100 % at once.
    pub fn set_boost_allowed(&self, on: bool) {
        self.shared.set_boost_allowed(on);
    }

    /// Call apps may be controlled (off by default).
    pub fn call_apps_allowed(&self) -> bool {
        self.shared.call_apps_allowed()
    }

    /// Lets call apps be controlled, or not; off, their taps go at once.
    pub fn set_call_apps_allowed(&self, on: bool) {
        self.shared.set_call_apps_allowed(on);
    }

    /// The smoothed level (0–1) of the running device levels. One reader only: the panel.
    pub fn device_levels(&self) -> std::collections::BTreeMap<toolcrab_platform::AudioSide, f32> {
        self.shared.device_levels()
    }

    /// Why the level of `side` is wanted but not running (`None`: running, or not wanted).
    pub fn level_error(
        &self,
        side: toolcrab_platform::AudioSide,
    ) -> Option<toolcrab_platform::TapError> {
        self.shared.level_error(side)
    }

    /// The volume (0..=1) of the default device of `side` (`None`: no volume control).
    pub fn device_volume(&self, side: toolcrab_platform::AudioSide) -> Option<f32> {
        self.shared.device_volume(side)
    }

    /// The volume of the default device of `side` in dB (`None`: no dB scale, or not macOS).
    pub fn device_volume_db(&self, side: toolcrab_platform::AudioSide) -> Option<f32> {
        self.shared.device_volume_db(side)
    }

    /// Sets the volume of the default device of `side` (clamped to 0..=1) without waiting,
    /// muting it at 0 % and unmuting it above where it has a mute control.
    pub fn set_device_volume(
        &self,
        side: toolcrab_platform::AudioSide,
        volume: f32,
    ) -> Result<f32, String> {
        self.shared.set_device_volume(side, volume, None)
    }

    /// [`Self::set_device_volume`] for a step of a slider drag; `start` is the device's
    /// [`Self::device_level`] when the drag began.
    pub fn drag_device_volume(
        &self,
        side: toolcrab_platform::AudioSide,
        volume: f32,
        start: Option<Level>,
    ) -> Result<f32, String> {
        self.shared.set_device_volume(side, volume, start)
    }

    /// The default device of `side` as the mute-at-zero rule sees it (`None`: no volume control).
    pub fn device_level(&self, side: toolcrab_platform::AudioSide) -> Option<Level> {
        self.shared.device_level(side)
    }

    /// The app `bundle_id` as the mute-at-zero rule sees it.
    pub fn volume_level(&self, bundle_id: &str) -> Level {
        self.shared.app_level(bundle_id)
    }

    /// The default device of `side` as the system last answered (`Missing` while stopped).
    pub fn default_device(
        &self,
        side: toolcrab_platform::AudioSide,
    ) -> toolcrab_platform::DefaultDevice {
        self.shared.answered_default(side)
    }

    /// The input devices now and the default one's UID.
    pub fn inputs(&self) -> (Vec<toolcrab_platform::OutputDevice>, Option<String>) {
        (self.shared.inputs(), self.shared.default_input())
    }

    /// Makes `uid` the default input device (the answer arrives with the next update).
    pub fn set_default_input(&self, uid: &str) -> Result<(), String> {
        self.shared.set_default_input(uid).map(|_| ())
    }

    /// The smoothed level (0–1) of every metered app by bundle id. One reader only: the mixer.
    pub fn levels(&self) -> std::collections::BTreeMap<String, f32> {
        self.shared.levels()
    }

    /// The spectrum bands (0..=1, low first) of every playing metered app; keeps the taps
    /// collecting samples while it is called.
    pub fn spectra(&self) -> std::collections::BTreeMap<String, [f32; service::spectrum::BANDS]> {
        self.shared.spectra()
    }

    /// The mute of the default device of `side` as the system last answered (`Absent` while
    /// stopped).
    pub fn device_mute(
        &self,
        side: toolcrab_platform::AudioSide,
    ) -> toolcrab_platform::ControlState<bool> {
        self.shared.answered_mute(side)
    }

    /// The system output mute (`None`: the device has no mute control, it could not be read, or
    /// not running).
    pub fn output_muted(&self) -> Option<bool> {
        self.shared.output_muted()
    }

    /// Mutes or unmutes all sound (the system output mute) without waiting; `None` toggles.
    pub fn mute_all(&self, muted: Option<bool>) -> Result<bool, String> {
        let muted = self.shared.mute_all(muted, Apply::Async)?;
        Ok(muted)
    }

    /// The microphone mute (`None`: the input device has no mute control, it could not be read,
    /// or not running).
    pub fn input_muted(&self) -> Option<bool> {
        self.shared.input_muted()
    }

    /// Mutes or unmutes the microphone without waiting; `None` toggles.
    pub fn mic_mute(&self, muted: Option<bool>) -> Result<bool, String> {
        let muted = self.shared.mic_mute(muted, Apply::Async)?;
        Ok(muted)
    }

    /// The output balance, -100 (left) to 100 (right); `None`: the device has none.
    pub fn output_balance(&self) -> Option<i32> {
        self.shared.output_balance()
    }

    /// Reads the output balance again; the value follows with a change notification.
    pub fn refresh_balance(&self) {
        self.shared.refresh_balance();
    }

    /// Sets the output balance (snapped to the centre near it) without waiting.
    pub fn set_output_balance(&self, balance: i32) -> Result<i32, String> {
        self.shared.set_output_balance(balance)
    }

    /// True while at least one app's sound is being changed (a volume tap runs).
    pub fn has_taps(&self) -> bool {
        self.shared.has_taps()
    }

    /// True while other apps are lowered for a recording, or coming back.
    pub fn ducked(&self) -> bool {
        self.shared.ducked()
    }
}

impl Feature for AudioFeature {
    fn id(&self) -> &'static str {
        "audio"
    }

    fn needs(&self) -> Option<toolcrab_platform::Capability> {
        Some(toolcrab_platform::Capability::PerAppVolume)
    }

    /// Its own tests run it on any OS, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || toolcrab_platform::capabilities().offers(self.needs())
    }

    /// What the service offers now, so what a command needs follows the same session as its
    /// handler (in tests, the fake one).
    fn offers(&self, capability: Option<toolcrab_platform::Capability>) -> bool {
        capability.is_none_or(|capability| self.shared.offers(capability))
    }

    fn name(&self) -> &'static str {
        "Per-app audio"
    }

    fn description(&self) -> &'static str {
        "Shows which apps play sound and changes their volume."
    }

    fn start(&mut self) -> Result<()> {
        let self_pid = toolcrab_platform::Pid(std::process::id());
        #[cfg(test)]
        if let Some((source, owner, dir)) = &self.fake {
            // Never the test process's real pid: it could equal one of the fake processes' pids.
            let self_pid = service::test_support::SELF;
            let store = VolumeStore::new(dir.clone());
            let service = AudioService::start(
                Box::new(source.clone()),
                owner.clone(),
                self_pid,
                self.shared.clone(),
                store,
                self.fake_players.clone(),
                self.fake_capabilities
                    .clone()
                    .unwrap_or_else(|| Arc::new(tests::native_boost)),
            )?;
            self.service = Some(service);
            self.follow_ducking();
            return Ok(());
        }
        let source = toolcrab_platform::system_audio_source()?;
        let owner: OwnerLookup = Arc::new(toolcrab_platform::owning_app);
        let store = volume_store()?;
        let players = toolcrab_platform::capabilities()
            .offers(Some(toolcrab_platform::Capability::PerAppPlayback))
            .then(|| Arc::new(service::SystemPlayers) as Arc<dyn service::Players>);
        self.service = Some(AudioService::start(
            source,
            owner,
            self_pid,
            self.shared.clone(),
            store,
            players,
            Arc::new(toolcrab_platform::capabilities),
        )?);
        self.follow_ducking();
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(ducking) = &self.ducking {
            ducking.disconnect();
        }
        self.service = None;
    }

    fn commands(&self) -> Vec<CommandSpec> {
        commands::specs()
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        commands::handle(&self.shared, self.service.is_some(), command)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use toolcrab_core::duck::{DuckHold, Ducking};
    use toolcrab_core::{ErrorCode, Registry};
    use toolcrab_platform::equalizer::{BANDS, EqPreset};
    use toolcrab_platform::{
        AudioProcess, AudioSide, AudioSnapshot, AudioSource, AudioWatch, ControlState,
        OnAudioUpdate, Pid, TapError, TapGain, TapMeter, VolumeTap,
    };

    pub(crate) use toolcrab_core::testing::TempDir;

    use crate::commands::{app_json, equalizer_change};

    /// Every audio function, the boost without a switch (as on macOS and Linux).
    pub(crate) fn native_boost() -> toolcrab_platform::Capabilities {
        toolcrab_platform::Capabilities::ALL.with(
            toolcrab_platform::Capability::DelayedBoost,
            toolcrab_platform::Support::Absent,
        )
    }

    /// What the fake audio system did, for the asserts.
    #[derive(Default)]
    pub(crate) struct FakeState {
        callback: Option<OnAudioUpdate>,
        snapshot: AudioSnapshot,
        /// The sides whose default device the next snapshots cannot find, and why.
        lookup_fails: std::collections::BTreeMap<AudioSide, TapError>,
        /// The sides whose mute (whose volume) the next snapshots cannot read, and why.
        mute_lookup_fails: std::collections::BTreeMap<AudioSide, TapError>,
        volume_lookup_fails: std::collections::BTreeMap<AudioSide, TapError>,
        watches: usize,
        /// The watches beside the service's own that live now, and all that ever came.
        second_watches: usize,
        looks: usize,
        /// Why such a watch gets an error in place of its snapshot.
        look_fails: Option<&'static str>,
        /// The default output as last emitted, whether its lookup failed or not.
        emitted_output: Option<String>,
        /// Live taps: pids → meter, and the device each plays to.
        taps: Vec<(Vec<u32>, Arc<TapMeter>, String)>,
        /// The output devices the next snapshot lists.
        outputs: Vec<toolcrab_platform::OutputDevice>,
        /// Each `set_default_output` call, in order.
        default_calls: Vec<String>,
        /// Why the system refuses every `set_default_output`.
        default_fails: Option<&'static str>,
        /// Every `start_tap` call, in order, when it came and the equalizer it was given.
        started: Vec<Vec<u32>>,
        /// The pids of the taps that were relative from the start.
        started_relative: Vec<Vec<u32>>,
        started_at: Vec<std::time::Instant>,
        started_equalizers: Vec<toolcrab_platform::equalizer::EqCurve>,
        /// The level each `start_tap` was given, before any later change.
        started_levels: Vec<TapGain>,
        fail_with: Option<TapError>,
        /// Holds each `start_tap` until the test answers it.
        tap_gate: Option<TapGate>,
        /// A device every tap towards fails on.
        fail_on: Option<String>,
        /// Live passive meters: pids → meter.
        meters: Vec<(Vec<u32>, Arc<TapMeter>)>,
        fail_meters: bool,
        /// How many `start_meter` calls came.
        meter_tries: usize,
        /// Answers `tap_handover_gap` (macOS: true).
        handover_gap: bool,
        /// The device each pid plays to itself (`own_outputs`); none listed: not known.
        own_outputs: std::collections::BTreeMap<u32, String>,
        /// Each `set_output_mute` call, in order.
        mute_calls: Vec<bool>,
        /// Why the system refuses every mute, of the output and of the input.
        mute_fails: Option<&'static str>,
        /// The device's mute as the next snapshot reports it (`None`: no mute control).
        output_muted: Option<bool>,
        input_muted: Option<bool>,
        mic_calls: Vec<bool>,
        /// The system output volume as the next snapshot reports it.
        output_volume: Option<f32>,
        /// The output balance (0..=1; `None`: the device has none).
        balance: Option<f32>,
        balance_reads: usize,
        /// Each `set_output_balance` call, in order.
        balance_calls: Vec<f32>,
        /// Each `set_volume` and `set_default_input` call, in order.
        volume_calls: Vec<(AudioSide, f32)>,
        input_calls: Vec<String>,
        /// The device levels running now.
        levels: Vec<(AudioSide, Arc<TapMeter>)>,
        /// The input side as the next snapshot reports it.
        inputs: Vec<toolcrab_platform::OutputDevice>,
        default_input: Option<String>,
        input_volume: Option<f32>,
        /// What `volume_db` answers per side (none listed: `None`).
        volume_dbs: std::collections::BTreeMap<AudioSide, f32>,
        balance_fails: bool,
        /// Each `set_output_balance` first says so here, then waits for a permit.
        balance_gate: Option<BalanceGate>,
        volume_fails: bool,
        /// What starting the microphone level answers (`None`: access granted), and the tries.
        mic_access: Option<TapError>,
        mic_tries: usize,
        /// What the microphone permission reads (`None`: not needed).
        mic_permission: Option<toolcrab_platform::Permission>,
        mic_permission_reads: usize,
        /// Runs once, on the controller thread, when the next tap has started.
        on_start: Option<Box<dyn FnOnce() + Send>>,
    }

    /// Says each `start_tap` in `entered`, then waits for its answer: the error, or `None` to
    /// start it. A gone test holds nothing.
    #[derive(Clone)]
    struct TapGate {
        entered: std::sync::mpsc::Sender<Vec<u32>>,
        answers: Arc<Mutex<std::sync::mpsc::Receiver<Option<TapError>>>>,
    }

    /// Holds each `set_output_balance` until the test lets it go on.
    #[derive(Clone)]
    struct BalanceGate {
        entered: std::sync::mpsc::Sender<()>,
        permits: Arc<Mutex<std::sync::mpsc::Receiver<()>>>,
    }

    /// Delivers updates synchronously and records taps.
    #[derive(Clone, Default)]
    pub(crate) struct FakeSource(Arc<Mutex<FakeState>>);

    /// The service's own watch, or one more beside it (`second`), which gets no later update.
    struct FakeWatch {
        state: Arc<Mutex<FakeState>>,
        second: bool,
    }

    impl AudioWatch for FakeWatch {}

    impl Drop for FakeWatch {
        fn drop(&mut self) {
            let mut state = self.state.lock().unwrap();
            if self.second {
                state.second_watches -= 1;
            } else {
                state.watches -= 1;
                state.callback = None;
            }
        }
    }

    struct FakeTap {
        state: Arc<Mutex<FakeState>>,
        meter: Arc<TapMeter>,
    }

    /// Removes itself from `FakeState::meters` when dropped.
    struct FakeMeter {
        state: Arc<Mutex<FakeState>>,
        meter: Arc<TapMeter>,
    }

    impl VolumeTap for FakeMeter {
        fn meter(&self) -> Arc<TapMeter> {
            self.meter.clone()
        }
    }

    impl Drop for FakeMeter {
        fn drop(&mut self) {
            self.state
                .lock()
                .unwrap()
                .meters
                .retain(|(_, meter)| !Arc::ptr_eq(meter, &self.meter));
        }
    }

    impl VolumeTap for FakeTap {
        fn meter(&self) -> Arc<TapMeter> {
            self.meter.clone()
        }
    }

    impl Drop for FakeTap {
        fn drop(&mut self) {
            self.state
                .lock()
                .unwrap()
                .taps
                .retain(|(_, meter, _)| !Arc::ptr_eq(meter, &self.meter));
        }
    }

    impl FakeState {
        /// Makes and keeps the snapshot with `processes` and the default output `output`.
        fn read(&mut self, processes: Vec<AudioProcess>, output: Option<String>) -> AudioSnapshot {
            let answered = |side, uid| match self.lookup_fails.get(&side) {
                Some(error) => Err(error.clone()),
                None => Ok(uid),
            };
            let mute = |side, muted: Option<bool>| match self.mute_lookup_fails.get(&side) {
                Some(error) => ControlState::Failed(error.clone()),
                None => muted.into(),
            };
            let volume = |side, volume: Option<f32>| match self.volume_lookup_fails.get(&side) {
                Some(error) => ControlState::Failed(error.clone()),
                None => volume.into(),
            };
            let snapshot = AudioSnapshot {
                processes,
                default_output: answered(AudioSide::Output, output).into(),
                output_muted: mute(AudioSide::Output, self.output_muted),
                input_muted: mute(AudioSide::Input, self.input_muted),
                output_volume: volume(AudioSide::Output, self.output_volume),
                outputs: self.outputs.clone(),
                default_input: answered(AudioSide::Input, self.default_input.clone()).into(),
                input_volume: volume(AudioSide::Input, self.input_volume),
                inputs: self.inputs.clone(),
            };
            self.snapshot = snapshot.clone();
            snapshot
        }
    }

    impl FakeSource {
        pub(crate) fn emit(&self, processes: Vec<AudioProcess>, output: Option<&str>) {
            // One delivery at a time, in the order the state changed.
            let callback = loop {
                let mut state = self.0.lock().unwrap();
                if let Some(callback) = state.callback.take() {
                    break callback;
                }
                if state.watches == 0 {
                    return;
                }
                drop(state);
                std::thread::yield_now();
            };
            let snapshot = {
                let mut state = self.0.lock().unwrap();
                state.emitted_output = output.map(str::to_string);
                let output = state.emitted_output.clone();
                state.read(processes, output)
            };
            callback(Ok(snapshot));
            let mut state = self.0.lock().unwrap();
            if state.watches > 0 {
                state.callback = Some(callback);
            }
        }

        /// From the next snapshot on, the lookup of `side`'s default device fails with `error`
        /// (`None`: it works again).
        pub(crate) fn fail_lookup(&self, side: AudioSide, error: Option<TapError>) {
            let fails = &mut self.0.lock().unwrap().lookup_fails;
            match error {
                Some(error) => fails.insert(side, error),
                None => fails.remove(&side),
            };
        }

        /// From the next snapshot on, the mute of `side`'s default device cannot be read because
        /// of `error` (`None`: it can again).
        pub(crate) fn fail_mute_lookup(&self, side: AudioSide, error: Option<TapError>) {
            let fails = &mut self.0.lock().unwrap().mute_lookup_fails;
            match error {
                Some(error) => fails.insert(side, error),
                None => fails.remove(&side),
            };
        }

        /// Like [`Self::fail_mute_lookup`], for the volume.
        fn fail_volume_lookup(&self, side: AudioSide, error: Option<TapError>) {
            let fails = &mut self.0.lock().unwrap().volume_lookup_fails;
            match error {
                Some(error) => fails.insert(side, error),
                None => fails.remove(&side),
            };
        }

        /// Live taps as (pids, gain rounded to 4 places, to compare floats exactly).
        fn taps(&self) -> Vec<(Vec<u32>, f32)> {
            let round = |gain: f32| (gain * 10_000.0).round() / 10_000.0;
            self.0
                .lock()
                .unwrap()
                .taps
                .iter()
                .map(|(pids, meter, _)| (pids.clone(), round(meter.level().gain)))
                .collect()
        }

        /// Whether the live tap on `pids` is relative (`None`: no tap).
        fn relative_on(&self, pids: &[u32]) -> Option<bool> {
            let state = self.0.lock().unwrap();
            let tap = state.taps.iter().find(|(on, _, _)| on == pids);
            tap.map(|(_, meter, _)| meter.level().relative)
        }

        /// Live taps as (pids, device they play to).
        fn tap_outputs(&self) -> Vec<(Vec<u32>, String)> {
            let state = self.0.lock().unwrap();
            state
                .taps
                .iter()
                .map(|(pids, _, output)| (pids.clone(), output.clone()))
                .collect()
        }

        /// Live passive meters as their pids.
        fn meters(&self) -> Vec<Vec<u32>> {
            let state = self.0.lock().unwrap();
            state.meters.iter().map(|(pids, _)| pids.clone()).collect()
        }

        /// The meter of the volume tap on `pids`.
        fn tap_meter_on(&self, pids: &[u32]) -> Arc<TapMeter> {
            let state = self.0.lock().unwrap();
            let found = state.taps.iter().find(|(on, _, _)| on == pids);
            found.expect("a volume tap on these pids").1.clone()
        }

        /// The meter of the passive tap on `pids`.
        fn meter_on(&self, pids: &[u32]) -> Arc<TapMeter> {
            let state = self.0.lock().unwrap();
            let found = state.meters.iter().find(|(on, _)| on == pids);
            found.expect("a meter on these pids").1.clone()
        }

        /// The running device levels, by side.
        fn levels(&self) -> Vec<AudioSide> {
            let state = self.0.lock().unwrap();
            state.levels.iter().map(|(side, _)| *side).collect()
        }

        fn level_meter(&self, side: AudioSide) -> Arc<TapMeter> {
            let state = self.0.lock().unwrap();
            let found = state.levels.iter().find(|(on, _)| *on == side);
            found.expect("a level on this side").1.clone()
        }

        /// The default input (and its volume) changes; the watcher reports it.
        fn external_input(&self, uid: Option<&str>, volume: Option<f32>) {
            let (processes, output) = {
                let mut state = self.0.lock().unwrap();
                state.default_input = uid.map(str::to_string);
                state.input_volume = volume;
                let snapshot = &state.snapshot;
                (snapshot.processes.clone(), snapshot.default_output.clone())
            };
            self.emit(processes, output.uid());
        }

        /// The system volume changes (the volume keys); the watcher reports it.
        fn external_volume(&self, volume: Option<f32>) {
            let (processes, output) = {
                let mut state = self.0.lock().unwrap();
                state.output_volume = volume;
                let snapshot = &state.snapshot;
                (snapshot.processes.clone(), snapshot.default_output.clone())
            };
            self.emit(processes, output.uid());
        }

        /// The device's mute changes outside Toolcrab (the mute key); the watcher reports it.
        fn external_mute(&self, muted: Option<bool>) {
            let (processes, output) = {
                let mut state = self.0.lock().unwrap();
                state.output_muted = muted;
                let snapshot = &state.snapshot;
                (snapshot.processes.clone(), snapshot.default_output.clone())
            };
            self.emit(processes, output.uid());
        }

        fn mute_calls(&self) -> Vec<bool> {
            self.0.lock().unwrap().mute_calls.clone()
        }

        fn fail_meters(&self, fail: bool) {
            self.0.lock().unwrap().fail_meters = fail;
        }

        fn started(&self) -> Vec<Vec<u32>> {
            self.0.lock().unwrap().started.clone()
        }

        /// When each `start_tap` call on `pids` came.
        fn started_at(&self, pids: &[u32]) -> Vec<std::time::Instant> {
            let state = self.0.lock().unwrap();
            state
                .started
                .iter()
                .zip(&state.started_at)
                .filter(|(started, _)| started.as_slice() == pids)
                .map(|(_, at)| *at)
                .collect()
        }

        /// Live taps as (pids, gain, balance), rounded.
        fn tap_balances(&self) -> Vec<(Vec<u32>, f32, f32)> {
            let round = |value: f32| (value * 10_000.0).round() / 10_000.0;
            let state = self.0.lock().unwrap();
            state
                .taps
                .iter()
                .map(|(pids, meter, _)| {
                    let level = meter.level();
                    (pids.clone(), round(level.gain), round(level.balance))
                })
                .collect()
        }

        fn tap_meter(&self, pids: &[u32]) -> Arc<TapMeter> {
            let state = self.0.lock().unwrap();
            let tap = state
                .taps
                .iter()
                .find(|(tapped, ..)| tapped.as_slice() == pids);
            tap.expect("a tap on these pids").1.clone()
        }

        /// Live taps as (pids, equalizer generation, curve).
        pub(crate) fn tap_equalizers(
            &self,
        ) -> Vec<(Vec<u32>, u32, toolcrab_platform::equalizer::EqCurve)> {
            let state = self.0.lock().unwrap();
            state
                .taps
                .iter()
                .map(|(pids, meter, _)| {
                    let (generation, gains) = meter.equalizer();
                    (pids.clone(), generation, gains)
                })
                .collect()
        }

        pub(crate) fn fail_taps(&self, error: Option<TapError>) {
            self.0.lock().unwrap().fail_with = error;
        }
    }

    impl AudioSource for FakeSource {
        fn processes(&self) -> Result<Vec<AudioProcess>> {
            Ok(self.0.lock().unwrap().snapshot.processes.clone())
        }

        fn watch(&self, on_update: OnAudioUpdate) -> Result<Box<dyn AudioWatch>> {
            let mut state = self.0.lock().unwrap();
            let second = state.watches > 0;
            let update = if second {
                state.looks += 1;
                state.second_watches += 1;
                match state.look_fails {
                    Some(why) => Err(anyhow::anyhow!(why)),
                    None => {
                        let processes = state.snapshot.processes.clone();
                        let output = state.emitted_output.clone();
                        Ok(state.read(processes, output))
                    }
                }
            } else {
                Ok(state.snapshot.clone())
            };
            drop(state);
            on_update(update);
            if !second {
                let mut state = self.0.lock().unwrap();
                state.callback = Some(on_update);
                state.watches += 1;
            }
            Ok(Box::new(FakeWatch {
                state: self.0.clone(),
                second,
            }))
        }

        fn start_tap(
            &self,
            pids: &[Pid],
            level: TapGain,
            equalizer: toolcrab_platform::equalizer::EqCurve,
            output: &str,
        ) -> Result<Box<dyn VolumeTap>, TapError> {
            let gate = self.0.lock().unwrap().tap_gate.clone();
            if let Some(gate) = gate {
                let _ = gate.entered.send(raw(pids));
                if let Ok(Some(error)) = gate.answers.lock().unwrap().recv() {
                    return Err(error);
                }
            }
            let mut state = self.0.lock().unwrap();
            state.started.push(raw(pids));
            state.started_at.push(std::time::Instant::now());
            state.started_equalizers.push(equalizer);
            state.started_levels.push(level);
            if let Some(error) = &state.fail_with {
                return Err(error.clone());
            }
            if state.fail_on.as_deref() == Some(output) {
                return Err(TapError::NoOutputDevice);
            }
            if level.relative {
                state.started_relative.push(raw(pids));
            }
            let meter = Arc::new(TapMeter::at(level));
            meter.set_equalizer(equalizer);
            state
                .taps
                .push((raw(pids), meter.clone(), output.to_string()));
            if let Some(on_start) = state.on_start.take() {
                drop(state);
                on_start();
            }
            Ok(Box::new(FakeTap {
                state: self.0.clone(),
                meter,
            }))
        }

        fn set_output_mute(&self, muted: bool) -> Result<()> {
            let (processes, output) = {
                let mut state = self.0.lock().unwrap();
                let no_control = state.output_muted.is_none();
                let no_control = no_control.then_some("this output device has no mute control");
                if let Some(failure) = state.mute_fails.or(no_control) {
                    state.mute_calls.push(muted);
                    anyhow::bail!(failure);
                }
                state.output_muted = Some(muted);
                let snapshot = &state.snapshot;
                (snapshot.processes.clone(), snapshot.default_output.clone())
            };
            // Like the real watcher: the device reports its new state, then the call counts as done.
            self.emit(processes, output.uid());
            self.0.lock().unwrap().mute_calls.push(muted);
            Ok(())
        }

        fn set_default_output(&self, uid: &str) -> Result<()> {
            let mut state = self.0.lock().unwrap();
            state.default_calls.push(uid.to_string());
            match state.default_fails {
                Some(failure) => anyhow::bail!(failure),
                None => Ok(()),
            }
        }

        fn set_input_mute(&self, muted: bool) -> Result<()> {
            let (processes, output) = {
                let mut state = self.0.lock().unwrap();
                state.mic_calls.push(muted);
                if let Some(failure) = state.mute_fails {
                    anyhow::bail!(failure);
                }
                if state.input_muted.is_none() {
                    anyhow::bail!("this input device has no mute control");
                }
                state.input_muted = Some(muted);
                let snapshot = &state.snapshot;
                (snapshot.processes.clone(), snapshot.default_output.clone())
            };
            self.emit(processes, output.uid());
            Ok(())
        }

        fn output_balance(&self) -> Result<Option<f32>> {
            let mut state = self.0.lock().unwrap();
            state.balance_reads += 1;
            Ok(state.balance)
        }

        fn set_output_balance(&self, balance: f32) -> Result<()> {
            let gate = self.0.lock().unwrap().balance_gate.clone();
            if let Some(gate) = gate {
                let _ = gate.entered.send(());
                let _ = gate.permits.lock().unwrap().recv();
            }
            let mut state = self.0.lock().unwrap();
            state.balance_calls.push(balance);
            if state.balance_fails {
                anyhow::bail!("the audio server said no");
            }
            if state.balance.is_none() {
                anyhow::bail!("this output device has no balance control");
            }
            state.balance = Some(balance);
            Ok(())
        }

        fn set_volume(&self, side: AudioSide, volume: f32) -> Result<()> {
            let mut state = self.0.lock().unwrap();
            state.volume_calls.push((side, volume));
            if state.volume_fails {
                anyhow::bail!("Invalid argument");
            }
            match side {
                AudioSide::Output => state.output_volume = Some(volume),
                AudioSide::Input => state.input_volume = Some(volume),
            }
            Ok(())
        }

        fn set_default_input(&self, uid: &str) -> Result<()> {
            self.0.lock().unwrap().input_calls.push(uid.to_string());
            Ok(())
        }

        fn volume_db(&self, side: AudioSide) -> Option<f32> {
            self.0.lock().unwrap().volume_dbs.get(&side).copied()
        }

        fn microphone(&self) -> toolcrab_platform::Permission {
            let mut state = self.0.lock().unwrap();
            state.mic_permission_reads += 1;
            state
                .mic_permission
                .unwrap_or(toolcrab_platform::Permission::NotNeeded)
        }

        fn start_level(&self, side: AudioSide) -> Result<Box<dyn VolumeTap>, TapError> {
            let meter = Arc::new(TapMeter::new(1.0));
            let mut state = self.0.lock().unwrap();
            if side == AudioSide::Input {
                state.mic_tries += 1;
                if let Some(error) = state.mic_access.clone() {
                    return Err(error);
                }
            }
            state.levels.push((side, meter.clone()));
            drop(state);
            Ok(Box::new(FakeLevel {
                state: self.0.clone(),
                meter,
            }))
        }

        fn tap_handover_gap(&self) -> bool {
            self.0.lock().unwrap().handover_gap
        }

        fn own_outputs(&self, pids: &[Pid]) -> Vec<String> {
            let state = self.0.lock().unwrap();
            pids.iter()
                .filter_map(|pid| state.own_outputs.get(&pid.0).cloned())
                .collect()
        }

        /// Decision record: `docs/adr/0033-audio-level-meters.md`.
        fn start_meter(&self, pids: &[Pid]) -> Result<Box<dyn VolumeTap>, TapError> {
            let mut state = self.0.lock().unwrap();
            state.meter_tries += 1;
            let there = &state.snapshot.processes;
            if !there.iter().any(|process| pids.contains(&process.pid)) {
                return Err(TapError::ProcessesGone);
            }
            if state.fail_with == Some(TapError::NoAudioThread) {
                return Err(TapError::NoAudioThread);
            }
            let refused = matches!(state.fail_with, Some(TapError::Refused { .. }));
            if state.fail_meters || refused {
                return Err(TapError::Refused {
                    step: "create the tap",
                    status: 1,
                });
            }
            let meter = Arc::new(TapMeter::new(1.0));
            state.meters.push((raw(pids), meter.clone()));
            Ok(Box::new(FakeMeter {
                state: self.0.clone(),
                meter,
            }))
        }
    }

    /// A device level of the fake; dropping it ends it.
    struct FakeLevel {
        state: Arc<Mutex<FakeState>>,
        meter: Arc<TapMeter>,
    }

    impl VolumeTap for FakeLevel {
        fn meter(&self) -> Arc<TapMeter> {
            self.meter.clone()
        }
    }

    impl Drop for FakeLevel {
        fn drop(&mut self) {
            let mut state = self.state.lock().unwrap();
            state
                .levels
                .retain(|(_, meter)| !Arc::ptr_eq(meter, &self.meter));
        }
    }

    use crate::service::Setting;
    use crate::service::points::tests::points;
    use crate::service::test_support::{owners, process};

    pub(crate) struct Setup {
        pub(crate) registry: Registry,
        pub(crate) source: FakeSource,
        pub(crate) handle: AudioHandle,
        pub(crate) dir: TempDir,
    }

    pub(crate) fn setup(name: &str) -> Setup {
        setup_of(name, AudioFeature::default())
    }

    /// `setup` with `feature` (built with its own options) in place of the default one.
    fn setup_of(name: &str, feature: AudioFeature) -> Setup {
        let dir = TempDir::new(name);
        let source = FakeSource::default();
        let owner: OwnerLookup = Arc::new(owners);
        let feature = AudioFeature {
            fake: Some((source.clone(), owner, dir.path().to_path_buf())),
            ..feature
        };
        let handle = feature.audio_handle();
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        Setup {
            registry,
            source,
            handle,
            dir,
        }
    }

    fn start(setup: &mut Setup) {
        assert!(setup.registry.sync(&|_| true).is_empty());
    }

    fn run(
        registry: &mut Registry,
        name: &str,
        args: Value,
    ) -> Result<Value, toolcrab_core::CommandError> {
        registry.dispatch(Command::new(name, args))
    }

    fn raw(pids: &[Pid]) -> Vec<u32> {
        pids.iter().map(|pid| pid.0).collect()
    }

    /// Waits until `done` (10 s at most).
    pub(crate) fn wait_until(what: &str, done: impl Fn() -> bool) {
        wait_until_within(what, Duration::from_secs(10), done);
    }

    /// Waits until the controller thread has handled everything queued before this call.
    pub(crate) fn drained(setup: &Setup) {
        setup.handle.shared.handled();
    }

    /// Waits until the controller has written every change queued before this call and is done with
    /// what follows the write.
    pub(crate) fn no_save_due(setup: &Setup) {
        wait_until("no save due", || !setup.handle.shared.save_due());
    }

    /// Asserts that the controller does nothing more by itself: no retry, poll, lease end or write
    /// is due, so only a new message can change anything.
    ///
    /// Decision record: `docs/adr/0131-tests-wait-on-state.md`.
    fn nothing_scheduled(setup: &Setup, what: &str) {
        no_save_due(setup);
        assert_eq!(setup.handle.shared.next_wake(), None, "{what}");
    }

    fn wait_until_within(what: &str, limit: Duration, done: impl Fn() -> bool) {
        let deadline = Instant::now() + limit;
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Browser helpers 101 and 102, Music 200, a daemon 600, Zoom 520.
    pub(crate) fn scene() -> Vec<AudioProcess> {
        vec![
            process(101, None, true),
            process(102, None, false),
            process(200, None, false),
            process(600, Some("com.example.daemon"), false),
            process(520, None, false),
        ]
    }

    /// Starts the module on `scene` and returns once its first plan is done: the rows show before it.
    pub(crate) fn started(setup: &mut Setup) {
        start(setup);
        setup.source.emit(scene(), Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 4);
        drained(setup);
    }

    /// A microphone at 50 % is plugged in and becomes the default input.
    pub(crate) fn plug_in_mic(setup: &Setup) {
        {
            let mut state = setup.source.0.lock().unwrap();
            state.inputs = vec![device("mic", "Built-in Mic")];
            state.default_input = Some("mic".into());
            state.input_volume = Some(0.5);
        }
        setup.source.emit(scene(), Some("speakers"));
        wait_until("input", || setup.handle.inputs().1.is_some());
    }

    /// From the next snapshot on, `uid` is the default input (`None`: there is none).
    pub(crate) fn give_default_input(setup: &Setup, uid: Option<&str>) {
        setup.source.0.lock().unwrap().default_input = uid.map(str::to_string);
    }

    /// The speakers and the microphone have a mute control, both off, and there is a second output
    /// device; call it before the start.
    pub(crate) fn give_mutes_and_desk(setup: &Setup) {
        let mut state = setup.source.0.lock().unwrap();
        state.outputs = vec![device("speakers", "Speakers"), device("desk", "Desk")];
        state.output_muted = Some(false);
        state.input_muted = Some(false);
    }

    /// The output device has a balance control, at `balance`.
    pub(crate) fn give_output_balance(setup: &Setup, balance: i32) {
        setup.source.0.lock().unwrap().balance = Some(service::balance_to_platform(balance));
        setup.handle.refresh_balance();
        wait_until("balance read", || {
            setup.handle.output_balance() == Some(balance)
        });
    }

    /// Music (200) and Zoom (520) play too; the browser (101, 102) plays; the daemon does not.
    fn loud_scene() -> Vec<AudioProcess> {
        vec![
            process(101, None, true),
            process(102, None, false),
            process(200, None, true),
            process(600, Some("com.example.daemon"), false),
            process(520, None, true),
        ]
    }

    fn metered(setup: &mut Setup) {
        start(setup);
        setup.source.emit(loud_scene(), Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 4);
        setup.handle.keep_metering();
        wait_until("meters", || setup.source.meters().len() == 2);
    }

    #[test]
    fn meters_start_only_on_request_for_playing_controllable_apps() {
        let mut setup = setup("au-meter-start");
        start(&mut setup);
        setup.source.emit(loud_scene(), Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 4);
        drained(&setup);
        nothing_scheduled(&setup, "no meter is about to start");
        assert!(
            setup.source.meters().is_empty(),
            "nothing before the mixer asks"
        );
        setup.handle.keep_metering();
        wait_until("meters", || setup.source.meters().len() == 2);
        let mut meters = setup.source.meters();
        meters.sort();
        assert_eq!(meters, [vec![101, 102], vec![200]]);
        assert!(setup.source.taps().is_empty(), "no volume taps");
    }

    #[test]
    fn a_metered_app_reports_audible_and_a_level() {
        let mut setup = setup("au-meter-level");
        metered(&mut setup);
        let music = |setup: &Setup| {
            setup
                .handle
                .apps()
                .into_iter()
                .find(|app| app.name == "Music")
                .unwrap()
        };
        assert_eq!(music(&setup).audible, Some(false), "known, silent so far");
        setup
            .source
            .meter_on(&[200])
            .record(0.5, 0.5, Instant::now());
        assert_eq!(music(&setup).audible, Some(true));
        let levels = setup.handle.levels();
        assert_eq!(levels["com.apple.Music"], service::display_level(0.5));
        assert_eq!(levels["com.example.Browser"], 0.0);
        assert!(!levels.contains_key("us.zoom.xos"));
        let browser = setup
            .handle
            .apps()
            .into_iter()
            .find(|a| a.name == "Browser")
            .unwrap();
        assert_eq!(browser.audible, Some(false));
    }

    #[test]
    fn spectra_ask_the_taps_for_samples_and_show_only_fresh_ones() {
        let mut setup = setup("au-meter-spectrum");
        metered(&mut setup);
        let meter = setup.source.meter_on(&[200]);
        let now = Instant::now();
        let tone: Vec<f32> = (0..service::spectrum::FFT_SIZE)
            .map(|n| (std::f32::consts::TAU * 1000.0 * n as f32 / 48_000.0).sin())
            .collect();
        meter.keep_samples(&tone, 1, 1.0, now);
        assert!(
            setup.handle.spectra().is_empty(),
            "not kept before the first request"
        );
        meter.keep_samples(&tone, 1, 1.0, Instant::now());
        let spectra = setup.handle.spectra();
        let music = spectra["com.apple.Music"];
        assert!(music.iter().any(|&band| band > 0.7), "{music:?}");
        assert!(
            !spectra.contains_key("com.example.Browser"),
            "a meter that kept nothing shows nothing"
        );
        assert!(!spectra.contains_key("us.zoom.xos"), "not metered");
    }

    #[test]
    fn meters_stop_about_a_second_after_the_requests_stop() {
        let mut setup = setup("au-meter-lease");
        metered(&mut setup);
        // The lease runs from the last request, and the meters may have taken a while to start.
        setup.handle.keep_metering();
        let started = Instant::now();
        wait_until_within("meters stopped", Duration::from_secs(3), || {
            setup.source.meters().is_empty()
        });
        let took = started.elapsed();
        assert!(
            took >= service::METER_LEASE - Duration::from_millis(100),
            "too early: {took:?}"
        );
        assert!(
            took < service::METER_LEASE + Duration::from_millis(500),
            "too late: {took:?}"
        );
        let music = setup
            .handle
            .apps()
            .into_iter()
            .find(|a| a.name == "Music")
            .unwrap();
        assert_eq!(music.audible, None, "unknown again");
    }

    #[test]
    fn renewed_requests_keep_the_meters_running() {
        let mut setup = setup("au-meter-renew");
        metered(&mut setup);
        let meters = || setup.source.0.lock().unwrap().meters.clone();
        stays_over_lease_ends(
            &setup,
            || setup.handle.keep_metering(),
            meters,
            |before| {
                let now = meters();
                now.len() == 2
                    && before.len() == 2
                    && now.iter().zip(before).all(|(a, b)| Arc::ptr_eq(&a.1, &b.1))
            },
            "the same two meters",
        );
    }

    #[test]
    fn a_renewed_request_moves_the_end_the_controller_waits_for() {
        let mut setup = setup("au-meter-renew-end");
        metered(&mut setup);
        let half = service::METER_LEASE / 2;
        let next_wake = || setup.handle.shared.next_wake();
        let moved_four_times = || {
            let mut renewed = Instant::now();
            setup.handle.keep_metering();
            drained(&setup);
            for _ in 0..4 {
                wait_until("half of the lease", || {
                    next_wake().is_none_or(|left| left <= half)
                });
                let asked = Instant::now();
                setup.handle.keep_metering();
                let left = next_wake();
                if renewed.elapsed() >= service::METER_LEASE || asked.elapsed() >= half {
                    return false;
                }
                assert!(
                    left.is_some_and(|left| left > half),
                    "the controller waits for the renewed end: {left:?}"
                );
                renewed = asked;
            }
            true
        };
        assert!(
            (0..5).any(|_| moved_four_times()),
            "this test never renewed in time"
        );
    }

    #[test]
    fn a_volume_change_replaces_the_meter_and_a_reset_brings_it_back() {
        let mut setup = setup("au-meter-volume");
        metered(&mut setup);
        setup.handle.set_volume("com.apple.Music", 50).unwrap();
        wait_until("volume tap", || setup.handle.has_taps());
        wait_until("meter gone", || setup.source.meters() == [vec![101, 102]]);
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)]);
        let state = setup.source.0.lock().unwrap();
        assert_eq!(state.meters.len() + state.taps.len(), 2, "one tap per app");
        drop(state);
        setup.handle.reset(Some("com.apple.Music")).unwrap();
        wait_until("meter back", || setup.source.meters().len() == 2);
        assert!(setup.source.taps().is_empty());
    }

    #[test]
    fn failed_meters_show_no_level_and_no_error() {
        let mut setup = setup("au-meter-fail");
        start(&mut setup);
        setup.source.fail_meters(true);
        setup.source.emit(loud_scene(), Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 4);
        setup.handle.keep_metering();
        drained(&setup);
        assert!(meter_tries(&setup) >= 1, "tried");
        assert!(setup.source.meters().is_empty());
        for app in setup.handle.apps() {
            assert_eq!(app.tap_error, None, "{}", app.name);
            assert_eq!(app.audible, None, "{}", app.name);
        }
        assert!(setup.handle.levels().is_empty());
        setup.handle.set_volume("com.apple.Music", 50).unwrap();
        wait_until("volume still works", || setup.handle.has_taps());
    }

    #[test]
    fn sort_mode_reads_its_config_word_and_defaults_to_fixed() {
        for mode in [SortMode::Fixed, SortMode::ActiveFirst] {
            assert_eq!(SortMode::from_config(mode.as_config()), mode);
        }
        for word in ["", "Active_First", "playing", " active_first"] {
            assert_eq!(SortMode::from_config(word), SortMode::Fixed, "{word:?}");
        }
    }

    #[test]
    fn audio_settings_round_trip_through_the_config() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| {
            settings
                .section::<AudioSettings>("audio")
                .map(|section| section.sort_mode())
        };
        assert_eq!(read(&settings).unwrap(), SortMode::Fixed, "no section");
        settings.set_key("audio", "future", 7);
        settings.set_key("audio", "sort", SortMode::ActiveFirst.as_config());
        assert_eq!(read(&settings).unwrap(), SortMode::ActiveFirst);
        assert_eq!(
            settings.other["audio"]["future"].as_integer(),
            Some(7),
            "other keys kept"
        );
        settings.set_key("audio", "sort", "sideways");
        assert_eq!(read(&settings).unwrap(), SortMode::Fixed, "unknown word");
        settings.set_key("audio", "sort", 3);
        assert!(
            read(&settings).is_err(),
            "not a string: the caller uses the default"
        );
    }

    #[test]
    fn the_strip_scroll_is_on_by_default_and_a_junk_value_reads_as_on() {
        let read = |settings: &toolcrab_core::Settings| {
            let (section, errors) = settings.section_by_key::<AudioSettings>("audio");
            (section.strip_scroll_to_panel, errors.len())
        };
        let mut settings = toolcrab_core::Settings::default();
        assert_eq!(read(&settings), (true, 0), "no section");
        settings.set_key("audio", "layout", MixerLayout::Strips.as_config());
        assert_eq!(read(&settings), (true, 0), "key missing");
        settings.set_key("audio", "strip_scroll_to_panel", false);
        assert_eq!(read(&settings), (false, 0));
        settings.set_key("audio", "strip_scroll_to_panel", "yes");
        assert_eq!(read(&settings), (true, 1), "a string");
        settings.set_key("audio", "strip_scroll_to_panel", 1);
        assert_eq!(read(&settings), (true, 1), "a number");
        assert_eq!(
            super::settings()
                .iter()
                .find(|spec| spec.key == "strip_scroll_to_panel")
                .unwrap()
                .default,
            serde_json::json!(true),
            "the registry's default"
        );
    }

    #[test]
    fn mic_listening_is_off_by_default_and_survives_a_save_and_load() {
        let dir = TempDir::new("au-listen-setting");
        let path = dir.path().join("config.toml");
        let read = |settings: &toolcrab_core::Settings| {
            settings
                .section::<AudioSettings>("audio")
                .map(|section| section.listen_mic)
        };
        let mut settings = toolcrab_core::Settings::default();
        assert!(!read(&settings).unwrap(), "off without a section");
        settings.set_key("audio", "sort", SortMode::ActiveFirst.as_config());
        assert!(!read(&settings).unwrap(), "off when the key is missing");
        settings.set_key("audio", "listen_mic", true);
        settings.save(&path).unwrap();
        let loaded = toolcrab_core::Settings::load(&path).unwrap();
        assert!(read(&loaded).unwrap());
        assert_eq!(
            loaded
                .section::<AudioSettings>("audio")
                .unwrap()
                .sort_mode(),
            SortMode::ActiveFirst,
            "the other keys kept"
        );
        settings.set_key("audio", "listen_mic", false);
        settings.save(&path).unwrap();
        assert!(!read(&toolcrab_core::Settings::load(&path).unwrap()).unwrap());
        settings.set_key("audio", "listen_mic", "yes");
        assert!(
            read(&settings).is_err(),
            "not a bool: the caller uses the default"
        );
    }

    /// Renews the meters' lease, as the mixer does while shown, until `done` (3 s at most).
    fn keep_metering_until(setup: &Setup, what: &str, done: impl Fn() -> bool) {
        renew_until(what, || setup.handle.keep_metering(), done);
    }

    /// Calls `renew` again and again until `done` (3 s at most).
    fn renew_until(what: &str, renew: impl Fn(), done: impl Fn() -> bool) {
        wait_until_within(what, Duration::from_secs(3), || {
            done() || {
                renew();
                false
            }
        });
    }

    /// Asserts that `same` holds for what `read` gave, after the controller has acted by itself at
    /// the old ends of two leases. `renew` runs all the time and sends the controller no message
    /// while the lease runs. An attempt in which this test itself let the lease lapse does not count.
    ///
    /// Decision record: `docs/adr/0131-tests-wait-on-state.md`.
    fn stays_over_lease_ends<T>(
        setup: &Setup,
        renew: impl Fn(),
        read: impl Fn() -> T,
        same: impl Fn(&T) -> bool,
        what: &str,
    ) {
        let shared = &setup.handle.shared;
        let lasted = || {
            let renewed = Cell::new(Instant::now());
            renew();
            drained(setup);
            let before = read();
            let ended = shared.lone_rounds();
            let lapsed = Cell::new(false);
            wait_until("two old lease ends", || {
                let last = renewed.replace(Instant::now());
                renew();
                lapsed.set(last.elapsed() >= service::METER_LEASE);
                lapsed.get() || shared.lone_rounds() >= ended + 2
            });
            let stayed = same(&before);
            if lapsed.get() || renewed.get().elapsed() >= service::METER_LEASE {
                return false;
            }
            assert!(stayed, "{what}");
            true
        };
        assert!(
            (0..5).any(|_| lasted()),
            "this test never renewed in time: {what}"
        );
    }

    fn meter_tries(setup: &Setup) -> usize {
        setup.source.0.lock().unwrap().meter_tries
    }

    #[test]
    fn a_failed_meter_is_tried_again_while_the_mixer_stays_open() {
        let mut setup = setup("au-meter-retry");
        start(&mut setup);
        setup.source.fail_meters(true);
        setup.source.emit(loud_scene(), Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 4);
        setup.handle.keep_metering();
        drained(&setup);
        assert!(meter_tries(&setup) >= 1, "tried");
        assert!(setup.source.meters().is_empty());
        setup.source.fail_meters(false);
        let fixed = Instant::now();
        keep_metering_until(&setup, "retried meters", || {
            setup.source.meters().len() == 2
        });
        let took = fixed.elapsed();
        assert!(
            took < Duration::from_millis(1500),
            "retried after about 1 s: {took:?}"
        );
    }

    #[test]
    fn a_stream_that_opens_or_moves_while_the_mixer_is_open_gets_a_meter() {
        let mut setup = setup("au-meter-open");
        start(&mut setup);
        setup.source.emit(scene(), Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 4);
        keep_metering_until(&setup, "browser meter", || {
            setup.source.meters() == [vec![101, 102]]
        });
        setup.source.emit(loud_scene(), Some("speakers"));
        keep_metering_until(&setup, "music meter", || setup.source.meters().len() == 2);
        let mut moved = loud_scene();
        moved.push(process(103, None, true));
        setup.source.emit(moved, Some("speakers"));
        keep_metering_until(&setup, "rebuilt browser meter", || {
            setup.source.meters().contains(&vec![101, 102, 103])
        });
        assert_eq!(
            setup.source.meters().len(),
            2,
            "the old browser meter is gone"
        );
        setup.source.emit(scene(), Some("speakers"));
        keep_metering_until(&setup, "music meter gone", || {
            setup.source.meters().len() == 1
        });
    }

    #[test]
    fn an_app_keeps_its_meter_until_its_volume_tap_runs() {
        let mut setup = setup("au-meter-handover");
        metered(&mut setup);
        let meters_at_start = Arc::new(Mutex::new(None));
        let (seen, state) = (meters_at_start.clone(), setup.source.0.clone());
        setup.source.0.lock().unwrap().on_start = Some(Box::new(move || {
            let meters: Vec<Vec<u32>> = state
                .lock()
                .unwrap()
                .meters
                .iter()
                .map(|m| m.0.clone())
                .collect();
            *seen.lock().unwrap() = Some(meters);
        }));
        setup.handle.set_volume("com.apple.Music", 40).unwrap();
        wait_until("tap", || meters_at_start.lock().unwrap().is_some());
        let at_start = meters_at_start.lock().unwrap().take().unwrap();
        assert!(
            at_start.contains(&vec![200]),
            "kept while it starts: {at_start:?}"
        );
        wait_until("then gone", || !setup.source.meters().contains(&vec![200]));
    }

    #[test]
    fn an_app_whose_volume_tap_failed_keeps_a_meter() {
        let mut setup = setup("au-meter-voltap-fail");
        metered(&mut setup);
        setup.source.fail_taps(Some(TapError::ProcessesGone));
        setup.handle.set_volume("com.apple.Music", 50).unwrap();
        keep_metering_until(&setup, "tap failure shown", || {
            setup
                .handle
                .apps()
                .iter()
                .any(|app| app.name == "Music" && app.tap_error.is_some())
        });
        keep_metering_until(&setup, "music meter back", || {
            setup.source.meters().contains(&vec![200])
        });
        assert!(setup.source.taps().is_empty());
    }

    /// Started with a device whose mute is off.
    fn with_mute(name: &str) -> Setup {
        let mut setup = setup(name);
        setup.source.0.lock().unwrap().output_muted = Some(false);
        started(&mut setup);
        wait_until("mute state", || setup.handle.output_muted() == Some(false));
        setup
    }

    #[test]
    fn mic_mute_toggles_takes_on_and_off_and_shows_in_status() {
        let mut setup = setup("au-mic");
        {
            let mut state = setup.source.0.lock().unwrap();
            state.output_muted = Some(false);
            state.input_muted = Some(false);
        }
        started(&mut setup);
        wait_until("mic state", || setup.handle.input_muted() == Some(false));
        assert_eq!(
            run(&mut setup.registry, MIC_MUTE, json!({})).unwrap(),
            json!({ "input_muted": true })
        );
        assert_eq!(setup.handle.input_muted(), Some(true));
        run(&mut setup.registry, MIC_MUTE, json!({ "muted": true })).unwrap();
        assert_eq!(setup.handle.input_muted(), Some(true), "on twice stays on");
        run(&mut setup.registry, MIC_MUTE, json!({ "muted": false })).unwrap();
        assert_eq!(
            run(&mut setup.registry, STATUS, json!({})).unwrap(),
            json!({
                "master_equalizer": "flat", "master_equalizer_saved": null, "master_equalizer_bands": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                "master_equalizer_points": [],
                "master_equalizer_on": false,
                "output_muted": false, "input_muted": false, "output_balance": null
            })
        );
        assert_eq!(
            setup.source.0.lock().unwrap().mic_calls,
            [true, true, false]
        );
        assert!(
            setup.source.mute_calls().is_empty(),
            "the output mute is untouched"
        );
        assert_eq!(setup.handle.mic_mute(None), Ok(true), "the UI path");
        wait_until("muted by the UI", || {
            setup.handle.input_muted() == Some(true)
        });
    }

    #[test]
    fn a_microphone_without_mute_control_is_reported_and_an_outside_change_arrives() {
        let mut setup = setup("au-mic-none");
        started(&mut setup);
        let error = run(&mut setup.registry, MIC_MUTE, json!({})).unwrap_err();
        assert!(
            error.message.contains("input device has no mute control"),
            "{}",
            error.message
        );
        assert_eq!(setup.handle.input_muted(), None);
        setup.source.0.lock().unwrap().input_muted = Some(true);
        setup.source.emit(scene(), Some("speakers"));
        wait_until("new input device read", || {
            setup.handle.input_muted() == Some(true)
        });
        setup.registry.sync(&|_| false);
        assert_eq!(setup.handle.input_muted(), None, "cleared on stop");
        assert!(run(&mut setup.registry, MIC_MUTE, json!({})).is_err());
    }

    #[test]
    fn mute_all_toggles_and_takes_an_explicit_state() {
        let mut setup = with_mute("au-mute-all");
        let toggled = run(&mut setup.registry, MUTE_ALL, json!({})).unwrap();
        assert_eq!(toggled, json!({ "output_muted": true }));
        assert_eq!(setup.handle.output_muted(), Some(true));
        let again = run(&mut setup.registry, MUTE_ALL, json!({})).unwrap();
        assert_eq!(again, json!({ "output_muted": false }), "toggle back");
        run(&mut setup.registry, MUTE_ALL, json!({ "muted": false })).unwrap();
        assert_eq!(
            setup.handle.output_muted(),
            Some(false),
            "explicit false keeps it off"
        );
        run(&mut setup.registry, MUTE_ALL, json!({ "muted": true })).unwrap();
        run(&mut setup.registry, MUTE_ALL, json!({ "muted": true })).unwrap();
        assert_eq!(
            setup.handle.output_muted(),
            Some(true),
            "explicit true twice stays on"
        );
        assert_eq!(setup.source.mute_calls(), [true, false, false, true, true]);
        assert_eq!(
            run(&mut setup.registry, STATUS, json!({})).unwrap(),
            json!({
                "master_equalizer": "flat", "master_equalizer_saved": null, "master_equalizer_bands": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                "master_equalizer_points": [],
                "master_equalizer_on": false,
                "output_muted": true, "input_muted": null, "output_balance": null
            })
        );
        assert!(setup.source.taps().is_empty(), "no app is tapped for this");
    }

    #[test]
    fn the_ui_path_returns_at_once_and_the_state_follows() {
        let setup = with_mute("au-mute-all-ui");
        assert_eq!(setup.handle.mute_all(None), Ok(true));
        wait_until("muted", || setup.handle.output_muted() == Some(true));
        assert_eq!(setup.handle.mute_all(Some(false)), Ok(false));
        wait_until("unmuted", || setup.handle.output_muted() == Some(false));
    }

    #[gpui::test]
    fn a_mute_run_as_an_action_waits_for_no_audio_server_and_tells_its_result(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;
        use toolcrab_core::Command;
        use toolcrab_ui::feature::HasUi;
        use toolcrab_ui::{Presentation, host::Host};

        #[derive(Default)]
        struct Asked {
            dispatched: usize,
            closed: usize,
        }
        impl gpui::Global for Asked {}

        let mut setup = setup("au-mute-action");
        {
            let mut state = setup.source.0.lock().unwrap();
            state.output_muted = Some(false);
            state.input_muted = Some(false);
            state.balance = Some(0.5);
        }
        started(&mut setup);
        wait_until("the mutes and the balance", || {
            let handle = &setup.handle;
            handle.output_muted() == Some(false)
                && handle.input_muted() == Some(false)
                && handle.output_balance().is_some()
        });
        let ui = AudioFeature::default().ui();
        let run_action = |id: &str, from, cx: &mut gpui::App| {
            let told = Rc::new(RefCell::new(Vec::new()));
            let tell = told.clone();
            let done = Box::new(move |succeeded, _: &mut gpui::App| {
                tell.borrow_mut().push(succeeded);
            });
            ui.run_action(Command::new(id, json!({})), from, done, cx);
            told.take()
        };
        let muted = |id: &str, cx: &gpui::App| {
            let actions = ui.actions(cx);
            let action = actions.iter().find(|action| action.id == id)?;
            Some(action.toggle.as_ref()?.on)
        };
        cx.update(|cx| {
            cx.set_global(Asked::default());
            cx.set_global(Host {
                dispatch: |_, cx| {
                    cx.global_mut::<Asked>().dispatched += 1;
                    false
                },
                leaves_panels: |name| name == MUTE_ALL,
                close_panels: |cx| cx.global_mut::<Asked>().closed += 1,
                ..toolcrab_ui::testing::quiet_host()
            });
            assert_eq!(
                run_action(MUTE_ALL, Presentation::Popover, cx),
                [false],
                "no model yet"
            );
            let model = ui::AudioModel::new(setup.handle.clone(), cx);
            // The service tells on its own thread; here the model is read by hand.
            setup.handle.on_change(|| {});
            cx.set_global(ui::contract::AudioUi(model));
        });

        let (entered, permit) = gate_balance_sets(&setup);
        assert_eq!(setup.handle.set_output_balance(-50), Ok(-50));
        let wait = Duration::from_secs(10);
        entered.recv_timeout(wait).expect("the set started");
        cx.update(|cx| {
            assert_eq!(run_action(MUTE_ALL, Presentation::Popover, cx), [true]);
            assert_eq!(muted(MUTE_ALL, cx), Some(true), "shown at once");
            assert_eq!(cx.global::<Asked>().closed, 1, "a listed command's rule");
            assert_eq!(run_action(MIC_MUTE, Presentation::Popover, cx), [true]);
            assert_eq!(muted(MIC_MUTE, cx), Some(true));
            assert_eq!(cx.global::<Asked>().closed, 1, "not listed: they stay");
            assert_eq!(cx.global::<Asked>().dispatched, 0, "no waiting command");
        });
        assert!(setup.source.mute_calls().is_empty(), "still to come");
        setup.source.0.lock().unwrap().balance_gate = None;
        permit.send(()).unwrap();
        wait_until("muted", || setup.source.mute_calls() == [true]);

        setup.registry.sync(&|_| false);
        cx.update(|cx| {
            for id in [MUTE_ALL, MIC_MUTE] {
                let told = run_action(id, Presentation::Popover, cx);
                assert_eq!(told, [false], "{id}: not running");
            }
            assert_eq!(cx.global::<Asked>().closed, 1, "a failure closes nothing");
        });
    }

    #[test]
    fn a_device_without_mute_control_is_reported_and_not_touched() {
        let mut setup = setup("au-mute-none");
        started(&mut setup);
        assert_eq!(setup.handle.output_muted(), None);
        assert_eq!(
            run(&mut setup.registry, STATUS, json!({})).unwrap(),
            json!({
                "master_equalizer": "flat", "master_equalizer_saved": null, "master_equalizer_bands": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                "master_equalizer_points": [],
                "master_equalizer_on": false,
                "output_muted": null, "input_muted": null, "output_balance": null
            })
        );
        let error = run(&mut setup.registry, MUTE_ALL, json!({})).unwrap_err();
        assert!(
            error.message.contains("no mute control"),
            "{}",
            error.message
        );
        assert_eq!(
            setup.handle.mute_all(Some(true)),
            Err("this output device has no mute control".into())
        );
        assert!(setup.source.mute_calls().is_empty());
    }

    fn with_balance(name: &str, balance: Option<f32>) -> Setup {
        let mut setup = setup(name);
        setup.source.0.lock().unwrap().balance = balance;
        started(&mut setup);
        let wanted = balance.map(service::balance_from_platform);
        wait_until("balance read", || setup.handle.output_balance() == wanted);
        setup
    }

    fn balance_calls(setup: &Setup) -> Vec<f32> {
        setup.source.0.lock().unwrap().balance_calls.clone()
    }

    #[test]
    fn the_balance_is_read_at_start_and_set_snapped_and_clamped() {
        let setup = with_balance("au-balance", Some(0.35));
        assert_eq!(setup.handle.output_balance(), Some(-30));
        assert_eq!(
            setup.handle.set_output_balance(3),
            Ok(0),
            "snaps to the centre"
        );
        assert_eq!(setup.handle.output_balance(), Some(0), "shown at once");
        assert_eq!(
            setup.handle.set_output_balance(-5),
            Ok(-5),
            "just outside the snap"
        );
        assert_eq!(setup.handle.set_output_balance(250), Ok(100));
        assert_eq!(setup.handle.set_output_balance(-100), Ok(-100));
        wait_until("four sets", || balance_calls(&setup).len() == 4);
        assert_eq!(balance_calls(&setup), [0.5, 0.475, 1.0, 0.0]);
        assert_eq!(setup.handle.output_balance(), Some(-100));
        assert!(setup.source.taps().is_empty(), "no app is tapped for this");
    }

    #[test]
    fn the_device_balance_command_sets_snapped_and_status_reads_it() {
        let mut setup = with_balance("au-device-balance", Some(0.35));
        let status = |setup: &mut Setup| run(&mut setup.registry, STATUS, json!({})).unwrap();
        assert_eq!(status(&mut setup)["output_balance"], -30);
        for (asked, set) in [(4, 0), (-4, 0), (5, 5), (-100, -100), (100, 100), (0, 0)] {
            assert_eq!(
                run(
                    &mut setup.registry,
                    DEVICE_BALANCE,
                    json!({ "balance": asked })
                )
                .unwrap(),
                json!({ "output_balance": set }),
                "{asked}"
            );
            assert_eq!(status(&mut setup)["output_balance"], set, "{asked}");
        }
        for outside in [101, -101] {
            let error = run(
                &mut setup.registry,
                DEVICE_BALANCE,
                json!({ "balance": outside }),
            )
            .unwrap_err();
            assert_eq!(
                error.code,
                toolcrab_core::ErrorCode::InvalidArgs,
                "{outside}"
            );
        }
        let error = run(&mut setup.registry, DEVICE_BALANCE, json!({})).unwrap_err();
        assert_eq!(error.code, toolcrab_core::ErrorCode::InvalidArgs);
        wait_until("six sets", || balance_calls(&setup).len() == 6);
        assert!(setup.source.taps().is_empty(), "no app is tapped for this");
    }

    /// Gates the fake's balance sets: each says it started on the first channel and waits for
    /// one permit from the second.
    fn gate_balance_sets(
        setup: &Setup,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (permit, permits) = std::sync::mpsc::channel();
        setup.source.0.lock().unwrap().balance_gate = Some(BalanceGate {
            entered: entered_tx,
            permits: Arc::new(Mutex::new(permits)),
        });
        (entered, permit)
    }

    #[test]
    fn a_set_applied_late_or_a_read_never_shows_over_a_newer_set() {
        let setup = with_balance("au-balance-late", Some(0.35));
        let (entered, permit) = gate_balance_sets(&setup);
        let wait = Duration::from_secs(10);

        assert_eq!(setup.handle.set_output_balance(-50), Ok(-50));
        entered.recv_timeout(wait).expect("the first set started");
        assert_eq!(setup.handle.set_output_balance(60), Ok(60));
        setup.handle.refresh_balance();
        permit.send(()).unwrap();
        entered.recv_timeout(wait).expect("the second set started");
        assert_eq!(balance_calls(&setup), [0.25]);
        assert_eq!(
            setup.handle.output_balance(),
            Some(60),
            "the late -50 hides nothing"
        );

        permit.send(()).unwrap();
        setup.source.0.lock().unwrap().balance_gate = None;
        setup.handle.refresh_balance();
        drained(&setup);
        assert_eq!(balance_calls(&setup), [0.25, 0.8]);
        assert_eq!(
            setup.handle.output_balance(),
            Some(60),
            "read after the set"
        );

        let (entered, permit) = gate_balance_sets(&setup);
        assert_eq!(setup.handle.set_output_balance(-20), Ok(-20));
        entered.recv_timeout(wait).expect("the set started");
        setup.handle.refresh_balance();
        assert_eq!(setup.handle.set_output_balance(30), Ok(30));
        permit.send(()).unwrap();
        entered.recv_timeout(wait).expect("the second set started");
        assert_eq!(
            setup.handle.output_balance(),
            Some(30),
            "the read waits for the set"
        );
        permit.send(()).unwrap();
        setup.source.0.lock().unwrap().balance_gate = None;
        setup.handle.refresh_balance();
        drained(&setup);
        assert_eq!(setup.handle.output_balance(), Some(30));
    }

    #[test]
    fn the_device_balance_command_fails_without_a_balance_control() {
        let mut setup = with_balance("au-device-balance-none", None);
        let error = run(
            &mut setup.registry,
            DEVICE_BALANCE,
            json!({ "balance": 30 }),
        )
        .unwrap_err();
        assert_eq!(error.message, "this output device has no balance control");
        assert!(balance_calls(&setup).is_empty());
    }

    #[test]
    fn a_device_without_balance_is_reported_and_not_touched() {
        let setup = with_balance("au-balance-none", None);
        assert_eq!(
            setup.handle.set_output_balance(30),
            Err("this output device has no balance control".into())
        );
        setup.handle.refresh_balance();
        wait_until("read again", || {
            setup.source.0.lock().unwrap().balance_reads >= 3
        });
        assert_eq!(setup.handle.output_balance(), None);
        assert!(balance_calls(&setup).is_empty());
    }

    #[test]
    fn the_balance_is_read_again_on_a_new_device_and_on_request_only() {
        let setup = with_balance("au-balance-reread", Some(0.5));
        let reads = || setup.source.0.lock().unwrap().balance_reads;
        let before = reads();
        setup.source.external_volume(Some(0.3));
        setup.source.emit(scene(), Some("speakers"));
        drained(&setup);
        assert_eq!(reads(), before);
        setup.source.0.lock().unwrap().balance = Some(1.0);
        setup.source.emit(scene(), Some("headphones"));
        wait_until("new device", || setup.handle.output_balance() == Some(100));
        assert_eq!(reads(), before + 1);
        setup.source.0.lock().unwrap().balance = Some(0.25);
        setup.source.emit(scene(), Some("headphones"));
        drained(&setup);
        assert_eq!(setup.handle.output_balance(), Some(100));
        setup.handle.refresh_balance();
        wait_until("refreshed", || setup.handle.output_balance() == Some(-50));
        let before = reads();
        setup.source.0.lock().unwrap().balance = None;
        setup.source.emit(scene(), None);
        wait_until("no device", || setup.handle.output_balance().is_none());
        assert_eq!(reads(), before + 1);
    }

    #[test]
    fn a_failed_balance_change_shows_the_device_value_again() {
        let setup = with_balance("au-balance-fail", Some(0.6));
        setup.source.0.lock().unwrap().balance_fails = true;
        assert_eq!(setup.handle.set_output_balance(-40), Ok(-40));
        wait_until("restored", || setup.handle.output_balance() == Some(20));
        assert_eq!(balance_calls(&setup), [0.3]);
    }

    #[test]
    fn the_balance_is_gone_while_stopped() {
        let mut setup = with_balance("au-balance-stop", Some(0.5));
        setup.registry.sync(&|_| false);
        assert_eq!(setup.handle.output_balance(), None);
        assert_eq!(
            setup.handle.set_output_balance(10),
            Err("per-app audio is not running".into())
        );
        setup.handle.refresh_balance();
        assert!(balance_calls(&setup).is_empty());
    }

    #[test]
    fn a_failed_mute_is_the_command_error_and_changes_nothing() {
        let mut setup = with_mute("au-mute-fail");
        setup.source.0.lock().unwrap().mute_fails = Some("the audio server said no");
        let error = run(&mut setup.registry, MUTE_ALL, json!({ "muted": true })).unwrap_err();
        assert!(error.message.contains("said no"), "{}", error.message);
        assert_eq!(setup.handle.output_muted(), Some(false));
    }

    #[test]
    fn a_mute_the_system_refuses_is_logged_once_and_says_so() {
        use toolcrab_core::testing::{capture_logs, logged};
        const WHY: &str = "the mute was refused with 0x2a";
        capture_logs();
        let lines = || {
            let mut lines = logged();
            lines.retain(|line| line.contains(WHY));
            lines
        };
        let mut setup = setup("au-mute-one-line");
        {
            let mut state = setup.source.0.lock().unwrap();
            state.output_muted = Some(false);
            state.input_muted = Some(false);
        }
        started(&mut setup);
        wait_until("the mutes", || {
            setup.handle.output_muted() == Some(false) && setup.handle.input_muted() == Some(false)
        });
        run(&mut setup.registry, MUTE_ALL, json!({ "muted": false })).unwrap();
        setup.source.0.lock().unwrap().mute_fails = Some(WHY);
        let output = format!("cannot change the output mute: {WHY}");
        let microphone = format!("cannot change the microphone mute: {WHY}");
        for (name, line) in [(MUTE_ALL, &output), (MIC_MUTE, &microphone)] {
            let before = lines().len();
            let refused = run(&mut setup.registry, name, json!({})).unwrap_err();
            assert_eq!(&lines()[before..], std::slice::from_ref(line), "{name}");
            assert_eq!(refused.message, WHY, "{name}: the caller's text");
            assert_eq!(refused.code, ErrorCode::Failed, "{name}");
            assert!(refused.is_logged(), "{name}: the app's buttons add no line");
        }

        let before = lines().len();
        assert_eq!(setup.handle.mute_all(None), Ok(true), "the panel's button");
        assert_eq!(setup.handle.mic_mute(None), Ok(true));
        drained(&setup);
        assert_eq!(lines()[before..], [output, microphone]);
    }

    #[test]
    fn a_mute_that_never_reached_the_system_is_left_for_the_caller_to_log() {
        let mut none = setup("au-mute-unlogged");
        started(&mut none);
        for name in [MUTE_ALL, MIC_MUTE] {
            let refused = run(&mut none.registry, name, json!({})).unwrap_err();
            assert!(refused.message.contains("no mute control"), "{refused}");
            assert!(!refused.is_logged(), "{name}");
        }

        let mut slow = with_balance("au-mute-no-answer", Some(0.5));
        slow.source.external_mute(Some(false));
        wait_until("the mute", || slow.handle.output_muted() == Some(false));
        let (entered, permit) = gate_balance_sets(&slow);
        assert_eq!(slow.handle.set_output_balance(-50), Ok(-50));
        let wait = Duration::from_secs(10);
        entered.recv_timeout(wait).expect("the set started");
        let refused = run(&mut slow.registry, MUTE_ALL, json!({})).unwrap_err();
        assert!(refused.message.contains("did not answer"), "{refused}");
        assert!(!refused.is_logged(), "no answer in time");
        slow.source.0.lock().unwrap().balance_gate = None;
        permit.send(()).unwrap();
    }

    fn device(uid: &str, name: &str) -> toolcrab_platform::OutputDevice {
        toolcrab_platform::OutputDevice {
            uid: uid.into(),
            name: name.into(),
            transport: toolcrab_platform::Transport::Headphones,
        }
    }

    /// Two devices, the default one "speakers", Music (200) running.
    fn with_devices(name: &str) -> Setup {
        let mut setup = setup(name);
        setup.source.0.lock().unwrap().outputs =
            vec![device("speakers", "Speakers"), device("desk", "Desk")];
        started(&mut setup);
        setup
    }

    #[test]
    fn outputs_list_the_devices_and_set_output_asks_the_source() {
        let mut setup = with_devices("au-outputs");
        let listed = run(&mut setup.registry, OUTPUTS, json!({})).unwrap();
        assert_eq!(listed.as_array().unwrap().len(), 2);
        assert_eq!(
            listed[0],
            json!({ "id": "speakers", "name": "Speakers", "transport": "headphones", "default": true })
        );
        assert_eq!(listed[1]["default"], false);
        let set = run(&mut setup.registry, SET_OUTPUT, json!({ "device": "desk" })).unwrap();
        assert_eq!(set["default"], "desk");
        assert_eq!(setup.source.0.lock().unwrap().default_calls, ["desk"]);
        assert!(run(&mut setup.registry, SET_OUTPUT, json!({ "device": "nope" })).is_err());
    }

    #[test]
    fn outputs_tell_no_default_device_from_one_that_could_not_be_read() {
        let mut setup = with_devices("au-outputs-unread");
        let mut listed = |error: Option<TapError>, output| {
            setup.source.fail_lookup(AudioSide::Output, error);
            setup.source.emit(scene(), output);
            drained(&setup);
            run(&mut setup.registry, OUTPUTS, json!({})).unwrap()
        };
        let speakers = |rest: Value| {
            let mut row =
                json!({ "id": "speakers", "name": "Speakers", "transport": "headphones" });
            let rest = rest.as_object().unwrap().clone();
            row.as_object_mut().unwrap().extend(rest);
            row
        };
        let present = listed(None, Some("speakers"));
        assert_eq!(present[0], speakers(json!({ "default": true })));
        let missing = listed(None, None);
        assert_eq!(missing[0], speakers(json!({ "default": false })));

        let step = "find the listed output";
        let failed = TapError::Failed { step, status: -50 };
        let unread = listed(Some(failed.clone()), Some("speakers"));
        let why = json!({ "default": null, "default_error": failed.to_string() });
        assert_eq!(unread[0], speakers(why));
        assert_eq!(unread[1]["default_error"], unread[0]["default_error"]);
        assert!(failed.to_string().contains("0xffffffce"), "with its code");
        assert_eq!(listed(None, Some("speakers")), present, "it works again");
    }

    /// The captured log lines that hold `text`.
    fn lines_with(text: &str) -> Vec<String> {
        let mut lines = toolcrab_core::testing::logged();
        lines.retain(|line| line.contains(text));
        lines
    }

    /// Runs a command as the app's own buttons do: an error without the mark is logged with the
    /// command's name.
    fn pressed(
        setup: &mut Setup,
        name: &str,
        args: Value,
    ) -> Result<Value, toolcrab_core::CommandError> {
        let answer = run(&mut setup.registry, name, args);
        if let Err(error) = &answer
            && !error.is_logged()
        {
            log::error!("{name}: {}", error.message);
        }
        answer
    }

    #[test]
    fn an_output_switch_the_system_refuses_is_logged_once_and_says_so() {
        const WHY: &str = "the switch was refused with 0x2b";
        const LINE: &str = "cannot switch the output device: the switch was refused with 0x2b";
        toolcrab_core::testing::capture_logs();
        let mut setup = with_devices("au-switch-one-line");
        let to = |device: &str| json!({ "device": device });
        pressed(&mut setup, SET_OUTPUT, to("desk")).unwrap();
        let switches = lines_with("cannot switch the output device");
        assert!(switches.is_empty(), "{switches:?}");
        let unknown = pressed(&mut setup, SET_OUTPUT, to("no-such-output")).unwrap_err();
        assert_eq!(
            lines_with("no-such-output"),
            [format!("{SET_OUTPUT}: {}", unknown.message)],
            "the caller's line"
        );

        setup.source.0.lock().unwrap().default_fails = Some(WHY);
        let refused = pressed(&mut setup, SET_OUTPUT, to("desk")).unwrap_err();
        assert_eq!(lines_with(WHY), [LINE]);
        assert_eq!(refused.message, WHY, "the caller's text");
        assert_eq!(refused.code, ErrorCode::Failed);

        assert_eq!(setup.handle.set_default_output("desk"), Ok(()));
        drained(&setup);
        assert_eq!(lines_with(WHY), [LINE, LINE], "the mixer's picker");
    }

    #[test]
    fn an_output_switch_without_an_answer_is_left_for_the_caller_to_log() {
        let mut slow = with_balance("au-switch-no-answer", Some(0.5));
        slow.source.0.lock().unwrap().outputs = vec![device("desk", "Desk")];
        slow.source.emit(scene(), Some("speakers"));
        drained(&slow);
        let (entered, permit) = gate_balance_sets(&slow);
        assert_eq!(slow.handle.set_output_balance(-50), Ok(-50));
        let wait = Duration::from_secs(10);
        entered.recv_timeout(wait).expect("the set started");
        let to_desk = json!({ "device": "desk" });
        let refused = run(&mut slow.registry, SET_OUTPUT, to_desk).unwrap_err();
        assert_eq!(
            refused.message,
            "the audio server did not answer within 3 seconds"
        );
        assert!(!refused.is_logged());
        slow.source.0.lock().unwrap().balance_gate = None;
        permit.send(()).unwrap();
    }

    /// Two devices and one app, `id`, which no other test's log lines name; the master is on.
    fn with_app_of_its_own(name: &str, id: &str) -> Setup {
        toolcrab_core::testing::capture_logs();
        let mut setup = setup(name);
        setup.source.0.lock().unwrap().outputs =
            vec![device("speakers", "Speakers"), device("desk", "Desk")];
        start(&mut setup);
        setup
            .source
            .emit(vec![process(600, Some(id), false)], Some("speakers"));
        wait_until("the app", || setup.handle.apps().len() == 1);
        setup.handle.set_master_equalizer_on(true);
        drained(&setup);
        setup
    }

    /// Every command that starts a tap of `app` on the default device.
    fn tap_commands(app: &str) -> [(&'static str, Value); 5] {
        [
            (SET, json!({ "app": app, "volume": 40 })),
            (BALANCE, json!({ "app": app, "balance": 50 })),
            (EQUALIZER, json!({ "app": app, "preset": "rock" })),
            (MUTE, json!({ "app": app })),
            (MASTER_EQUALIZER, json!({ "preset": "rock" })),
        ]
    }

    #[test]
    fn a_tap_that_does_not_start_is_logged_once_and_says_so() {
        const APP: &str = "com.example.one-line";
        let mut setup = with_app_of_its_own("au-tap-one-line", APP);
        let to = |device: &str| json!({ "app": APP, "device": device });
        for (name, args) in tap_commands(APP) {
            pressed(&mut setup, name, args).unwrap();
            assert_eq!(setup.source.taps().len(), 1, "{name}");
            run(&mut setup.registry, RESET, json!({})).unwrap();
            wait_until("no tap", || setup.source.taps().is_empty());
            drained(&setup);
        }
        pressed(&mut setup, APP_OUTPUT, to("desk")).unwrap();
        pressed(&mut setup, APP_OUTPUT, to("default")).unwrap();
        wait_until("no routed tap", || setup.source.taps().is_empty());
        drained(&setup);
        assert!(lines_with(APP).is_empty(), "{:?}", lines_with(APP));

        let step = "create the one-line tap";
        for error in [
            TapError::Refused { step, status: 42 },
            TapError::Failed { step, status: 43 },
        ] {
            let why = error.to_string();
            setup.source.fail_taps(Some(error));
            for (name, args) in tap_commands(APP) {
                let before = lines_with(&why).len();
                let refused = pressed(&mut setup, name, args).unwrap_err();
                let lines = lines_with(&why).split_off(before);
                assert_eq!(lines.len(), 1, "{name}: {lines:?}");
                assert!(lines[0].contains(APP), "{name}: {lines:?}");
                assert_eq!(refused.message, why, "{name}: the caller's text");
                assert_eq!(refused.code, ErrorCode::Failed, "{name}");
                drained(&setup);
            }
        }

        let error = TapError::NoAudioThread;
        let before = lines_with(APP).len();
        setup.source.fail_taps(Some(error.clone()));
        let refused = pressed(&mut setup, APP_OUTPUT, to("desk")).unwrap_err();
        assert_eq!(
            lines_with(APP)[before..],
            [format!("{APP} cannot play on its chosen device ({error})")]
        );
        assert_eq!(
            refused.message,
            format!("{APP} on Desk: saved, not applied: {error}")
        );
    }

    #[test]
    fn a_tap_that_was_not_tried_has_one_log_line_whoever_wrote_it() {
        const APP: &str = "com.example.not-tried";
        let mut setup = with_app_of_its_own("au-tap-not-tried", APP);
        let to_unknown = json!({ "app": APP, "device": "no-such-desk" });
        let unknown = pressed(&mut setup, APP_OUTPUT, to_unknown).unwrap_err();
        assert_eq!(
            lines_with("no-such-desk"),
            [format!("{APP_OUTPUT}: {}", unknown.message)]
        );

        let app = || vec![process(600, Some(APP), false)];
        setup.source.emit(app(), None);
        drained(&setup);
        for (name, args) in tap_commands(APP) {
            let before = toolcrab_core::testing::logged_here().len();
            let refused = pressed(&mut setup, name, args).unwrap_err();
            assert_eq!(refused.message, "there is no audio output device", "{name}");
            assert_eq!(
                toolcrab_core::testing::logged_here()[before..],
                [format!("{name}: there is no audio output device")],
                "the caller's line"
            );
            run(&mut setup.registry, RESET, json!({})).unwrap();
        }
        assert!(lines_with(APP).is_empty(), "{:?}", lines_with(APP));

        let step = "find the output of a tap not tried";
        let failed = TapError::Failed { step, status: -50 };
        setup
            .source
            .fail_lookup(AudioSide::Output, Some(failed.clone()));
        setup.source.emit(app(), Some("speakers"));
        drained(&setup);
        for (name, args) in tap_commands(APP) {
            let refused = pressed(&mut setup, name, args).unwrap_err();
            assert_eq!(refused.message, failed.to_string(), "{name}");
            assert_eq!(lines_with(step), [failed.to_string()], "{name}: the lookup");
            run(&mut setup.registry, RESET, json!({})).unwrap();
        }
    }

    #[test]
    fn a_routed_app_plays_on_its_device_and_falls_back_while_it_is_gone() {
        let mut setup = with_devices("au-route");
        let routed = run(
            &mut setup.registry,
            APP_OUTPUT,
            json!({ "app": "Music", "device": "Desk" }),
        )
        .unwrap();
        assert_eq!(
            routed,
            json!({ "app": "com.apple.Music", "device": "desk", "name": "Desk" })
        );
        wait_until("the routed tap", || {
            setup.source.tap_outputs() == [(vec![200], "desk".to_string())]
        });
        assert_eq!(setup.source.taps(), [(vec![200], 1.0)], "tapped at 100 %");
        assert_eq!(
            setup.source.relative_on(&[200]),
            Some(false),
            "a routed tap is no duck tap"
        );
        setup.source.0.lock().unwrap().outputs = vec![device("speakers", "Speakers")];
        setup.source.emit(scene(), Some("speakers"));
        wait_until("no tap", || setup.source.taps().is_empty());
        let music = setup
            .handle
            .apps()
            .into_iter()
            .find(|app| app.name == "Music")
            .unwrap();
        assert_eq!(
            music.output,
            Some(service::AppOutput {
                uid: "desk".into(),
                name: "Desk".into(),
                connected: false
            }),
            "the choice stays, shown as not connected"
        );
        setup.source.0.lock().unwrap().outputs =
            vec![device("speakers", "Speakers"), device("desk", "Desk")];
        setup.source.emit(scene(), Some("speakers"));
        wait_until("routed again", || {
            setup.source.tap_outputs() == [(vec![200], "desk".to_string())]
        });
        setup.source.emit(scene(), Some("desk"));
        wait_until("no tap on the default", || setup.source.taps().is_empty());
        run(
            &mut setup.registry,
            APP_OUTPUT,
            json!({ "app": "com.apple.Music", "device": "default" }),
        )
        .unwrap();
        assert_eq!(
            setup
                .handle
                .apps()
                .into_iter()
                .find(|app| app.name == "Music")
                .unwrap()
                .output,
            None
        );
    }

    #[test]
    fn a_routed_app_with_a_volume_rebuilds_to_the_default_when_its_device_goes() {
        let mut setup = with_devices("au-route-volume");
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 50 }),
        )
        .unwrap();
        run(
            &mut setup.registry,
            APP_OUTPUT,
            json!({ "app": "Music", "device": "desk" }),
        )
        .unwrap();
        wait_until("on desk", || {
            setup.source.tap_outputs() == [(vec![200], "desk".to_string())]
        });
        setup.source.0.lock().unwrap().outputs = vec![device("speakers", "Speakers")];
        setup.source.emit(scene(), Some("speakers"));
        wait_until("on the default", || {
            setup.source.tap_outputs() == [(vec![200], "speakers".to_string())]
        });
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)], "the volume stays");
    }

    #[test]
    fn a_route_that_fails_twice_plays_on_the_default_with_its_volume() {
        let mut setup = with_devices("au-route-fails");
        setup.source.0.lock().unwrap().fail_on = Some("desk".into());
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 50 }),
        )
        .unwrap();
        let refused = run(
            &mut setup.registry,
            APP_OUTPUT,
            json!({ "app": "Music", "device": "desk" }),
        )
        .unwrap_err();
        assert_eq!(
            refused.message,
            format!(
                "com.apple.Music on Desk: saved, not applied: {}",
                TapError::NoOutputDevice
            )
        );
        wait_until("on the default", || {
            setup.source.tap_outputs() == [(vec![200], "speakers".to_string())]
        });
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)], "the volume stays");
        assert_eq!(starts_on(&setup, &[200]), 4, "set, desk twice, default");
        let music = setup
            .handle
            .apps()
            .into_iter()
            .find(|app| app.name == "Music");
        assert_eq!(
            music.and_then(|app| app.output).map(|output| output.uid),
            Some("desk".to_string()),
            "the choice stays saved"
        );
    }

    #[test]
    fn a_failed_route_is_tried_again_only_when_the_device_list_changes() {
        let setup = with_devices("au-route-list-changes");
        setup.source.0.lock().unwrap().fail_on = Some("desk".into());
        setup.handle.set_volume(MUSIC, 50).unwrap();
        drained(&setup);
        setup.handle.set_app_output(MUSIC, Some("desk")).unwrap();
        wait_until("on the default after two tries", || {
            starts_on(&setup, &[200]) == 4
                && setup.source.tap_outputs() == [(vec![200], "speakers".to_string())]
        });
        setup.source.0.lock().unwrap().fail_on = None;

        setup.source.emit(scene(), Some("speakers"));
        drained(&setup);
        assert_eq!(starts_on(&setup, &[200]), 4, "the same devices: not tried");
        assert_eq!(
            setup.source.tap_outputs(),
            [(vec![200], "speakers".to_string())]
        );

        let tv = device("tv", "TV");
        setup.source.0.lock().unwrap().outputs.push(tv);
        setup.source.emit(scene(), Some("speakers"));
        drained(&setup);
        assert_eq!(
            setup.source.tap_outputs(),
            [(vec![200], "desk".to_string())]
        );
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)], "the volume stays");
    }

    /// Decision record: `docs/adr/0029-audio-command-answers.md`.
    #[test]
    fn a_route_neither_saved_nor_applied_says_so() {
        let mut setup = with_devices("au-route-unsaved");
        let file = setup.dir.path().join("volumes.json");
        let _ = std::fs::remove_file(&file);
        std::fs::create_dir_all(file.join("blocked")).unwrap();
        let route = |setup: &mut Setup, device: &str| {
            run(
                &mut setup.registry,
                APP_OUTPUT,
                json!({ "app": "Music", "device": device }),
            )
            .map_err(|error| error.message)
        };
        assert!(route(&mut setup, "desk").is_ok());
        assert!(route(&mut setup, "default").is_ok());
        // A route back to the default does not wait; a desk tap still there would serve the next.
        wait_until("the desk tap gone", || setup.source.taps().is_empty());
        setup.source.0.lock().unwrap().fail_on = Some("desk".into());
        let why = TapError::NoOutputDevice;
        assert_eq!(
            route(&mut setup, "desk"),
            Err(format!(
                "com.apple.Music on Desk: not saved, not applied: {why}"
            ))
        );
        std::fs::remove_dir_all(&file).unwrap();
        assert!(route(&mut setup, "default").is_ok());
        assert_eq!(
            route(&mut setup, "desk"),
            Err(format!(
                "com.apple.Music on Desk: saved, not applied: {why}"
            )),
            "saved again: only the tap failed"
        );
    }

    #[test]
    fn the_uis_route_that_fails_returns_at_once_and_stays_saved() {
        let setup = with_devices("au-route-fails-ui");
        setup.source.0.lock().unwrap().fail_on = Some("desk".into());
        assert_eq!(
            setup.handle.set_app_output("com.apple.Music", Some("desk")),
            Ok(())
        );
        wait_until("tried on desk", || starts_on(&setup, &[200]) >= 1);
        let music = setup
            .handle
            .apps()
            .into_iter()
            .find(|app| app.name == "Music");
        assert_eq!(
            music.and_then(|app| app.output).map(|output| output.uid),
            Some("desk".to_string())
        );
    }

    #[test]
    fn a_waited_route_back_to_the_default_or_of_an_app_not_playing_succeeds() {
        let mut setup = with_devices("au-route-default");
        setup.source.0.lock().unwrap().fail_on = Some("desk".into());
        let back = run(
            &mut setup.registry,
            APP_OUTPUT,
            json!({ "app": "Music", "device": "default" }),
        )
        .unwrap();
        assert_eq!(
            back,
            json!({ "app": "com.apple.Music", "device": null, "name": "System default" })
        );
        let absent = run(
            &mut setup.registry,
            APP_OUTPUT,
            json!({ "app": "com.example.Absent", "device": "desk" }),
        )
        .unwrap();
        assert_eq!(absent["device"], "desk", "saved for when it plays");
    }

    #[test]
    fn deny_list_apps_and_unknown_devices_are_refused() {
        let mut setup = with_devices("au-route-refused");
        let zoom = run(
            &mut setup.registry,
            APP_OUTPUT,
            json!({ "app": "us.zoom.xos", "device": "desk" }),
        );
        assert!(zoom.unwrap_err().message.contains("call app"));
        assert!(
            run(
                &mut setup.registry,
                APP_OUTPUT,
                json!({ "app": "Music", "device": "nope" })
            )
            .is_err()
        );
        assert!(setup.source.taps().is_empty());
    }

    #[test]
    fn a_saved_choice_of_an_unknown_device_shows_as_not_connected() {
        let mut setup = setup("au-route-saved");
        let store = VolumeStore::new(setup.dir.path().to_path_buf());
        let saved: std::collections::BTreeMap<String, service::Route> = [(
            "com.apple.Music".to_string(),
            service::Route {
                uid: "old-device".into(),
                name: "Old".into(),
            },
        )]
        .into();
        store
            .save_all(
                &Default::default(),
                &saved,
                Default::default(),
                &Default::default(),
            )
            .unwrap();
        setup.source.0.lock().unwrap().outputs = vec![device("speakers", "Speakers")];
        started(&mut setup);
        let music = setup
            .handle
            .apps()
            .into_iter()
            .find(|app| app.name == "Music")
            .unwrap();
        assert_eq!(music.output.map(|output| output.connected), Some(false));
        assert!(setup.source.taps().is_empty(), "plays on the default");
    }

    #[test]
    fn a_new_default_output_posts_a_notice() {
        let (setup, got) = with_notices("au-output-notice");
        setup.source.0.lock().unwrap().outputs =
            vec![device("speakers", "Speakers"), device("desk", "Desk")];
        setup.source.emit(scene(), Some("speakers"));
        setup.source.emit(scene(), Some("desk"));
        wait_until("the notice", || {
            got.lock()
                .unwrap()
                .iter()
                .any(|notice| notice.kind == service::OUTPUT_NOTICE)
        });
        let notice = got
            .lock()
            .unwrap()
            .iter()
            .find(|notice| notice.kind == service::OUTPUT_NOTICE)
            .cloned()
            .unwrap();
        assert_eq!(notice.text, "Desk");
        assert_eq!(notice.glyph, toolcrab_core::notice::Glyph::Headphones);
    }

    #[test]
    fn a_failed_device_lookup_is_logged_once_per_failure_and_keeps_the_apps() {
        use toolcrab_core::testing::{capture_logs, logged};
        capture_logs();
        let setup = with_devices("au-lookup-log");
        let step = "find the default test output";
        let failed = TapError::Failed { step, status: -50 };
        let lines = || logged().iter().filter(|line| line.contains(step)).count();
        let read = |error: Option<&TapError>| {
            setup.source.fail_lookup(AudioSide::Output, error.cloned());
            setup.source.emit(scene(), Some("speakers"));
            drained(&setup);
            assert_eq!(setup.handle.apps().len(), 4, "the snapshot goes on");
            assert_eq!(setup.handle.outputs().1.is_none(), error.is_some());
            lines()
        };
        assert_eq!(read(None), 0);
        assert_eq!(read(Some(&failed)), 1);
        assert_eq!(read(Some(&failed)), 1, "the same failure");
        assert_eq!(read(None), 1, "it works again");
        assert_eq!(read(Some(&failed)), 2, "it failed again");
        assert!(logged().contains(&failed.to_string()), "with its code");
    }

    /// The speakers and a microphone; then the lookup of both default devices fails with an error
    /// of `step`, and the system reports nothing more.
    fn with_unread_devices(name: &str, step: &'static str) -> Setup {
        toolcrab_core::testing::capture_logs();
        let setup = with_devices(name);
        plug_in_mic(&setup);
        for side in [AudioSide::Output, AudioSide::Input] {
            let failed = TapError::Failed { step, status: -50 };
            setup.source.fail_lookup(side, Some(failed));
        }
        setup.source.emit(scene(), Some("speakers"));
        drained(&setup);
        for side in [AudioSide::Output, AudioSide::Input] {
            assert!(setup.handle.default_device(side).failure().is_some());
        }
        setup
    }

    #[test]
    fn a_failed_default_lookup_is_tried_again_until_the_system_answers() {
        use toolcrab_platform::DefaultDevice;
        let step = "find a device that comes back";
        let setup = with_unread_devices("au-lookup-again", step);
        let state = || setup.source.0.lock().unwrap();
        wait_until("two more tries", || state().looks >= 2);
        drained(&setup);
        assert_eq!(setup.handle.outputs().1, None);
        assert_eq!(lines_with(step).len(), 2, "one line for each side");

        for side in [AudioSide::Output, AudioSide::Input] {
            setup.source.fail_lookup(side, None);
        }
        wait_until("both devices", || {
            [AudioSide::Output, AudioSide::Input].map(|side| setup.handle.default_device(side))
                == ["speakers", "mic"].map(|uid| DefaultDevice::Present(uid.into()))
        });
        assert_eq!(setup.handle.outputs().1.as_deref(), Some("speakers"));
        drained(&setup);
        nothing_scheduled(&setup, "no try after the answer");
        assert_eq!(lines_with(step).len(), 2);
        assert_eq!(state().second_watches, 0, "each try ends its watch");

        setup.source.emit(scene(), Some("desk"));
        drained(&setup);
        let now = setup.handle.default_device(AudioSide::Output);
        assert_eq!(now.uid(), Some("desk"), "the service still hears changes");
    }

    #[test]
    fn a_missing_default_device_ends_the_tries() {
        use toolcrab_platform::DefaultDevice;
        let setup = with_unread_devices("au-lookup-missing", "find a device that is gone");
        {
            let mut state = setup.source.0.lock().unwrap();
            state.lookup_fails.clear();
            state.emitted_output = None;
            state.default_input = None;
        }
        wait_until("both answers", || {
            [AudioSide::Output, AudioSide::Input].map(|side| setup.handle.default_device(side))
                == [DefaultDevice::Missing, DefaultDevice::Missing]
        });
        drained(&setup);
        nothing_scheduled(&setup, "no try after the answer");
    }

    #[test]
    fn a_default_lookup_that_waiting_cannot_cure_is_not_tried_again() {
        let setup = with_unread_devices("au-lookup-stays", "find a device that stays away");
        for side in [AudioSide::Output, AudioSide::Input] {
            let ended = Some(TapError::NoAudioThread);
            setup.source.fail_lookup(side, ended);
        }
        setup.source.emit(scene(), Some("speakers"));
        drained(&setup);
        nothing_scheduled(&setup, "no try");
    }

    #[test]
    fn a_try_that_gets_no_snapshot_is_logged_once_and_the_tries_go_on() {
        let setup = with_unread_devices("au-lookup-no-answer", "find a device in a dead system");
        let state = || setup.source.0.lock().unwrap();
        let why = "the test system answers nothing";
        state().look_fails = Some(why);
        wait_until("two more tries", || state().looks >= 2);
        drained(&setup);
        let line = format!("cannot look up the default devices again: {why}");
        assert_eq!(lines_with(why), [line]);
        assert_eq!(setup.handle.apps().len(), 4, "the last snapshot stays");
        {
            let mut state = state();
            state.look_fails = None;
            state.lookup_fails.clear();
        }
        wait_until("the speakers", || {
            setup.handle.outputs().1.as_deref() == Some("speakers")
        });
    }

    #[test]
    fn a_failed_control_lookup_is_logged_once_per_device_side_and_control() {
        use toolcrab_core::testing::{capture_logs, logged};
        capture_logs();
        let setup = with_devices("au-control-log");
        plug_in_mic(&setup);
        let step = "look up the test device's control";
        let failed = TapError::Failed { step, status: -50 };
        let lines = || logged().iter().filter(|line| line.contains(step)).count();
        let read = |output: &str| {
            setup.source.emit(scene(), Some(output));
            drained(&setup);
            lines()
        };
        assert_eq!(read("speakers"), 0);
        let fail = |error: Option<&TapError>| {
            for side in [AudioSide::Output, AudioSide::Input] {
                setup.source.fail_mute_lookup(side, error.cloned());
                setup.source.fail_volume_lookup(side, error.cloned());
            }
        };
        fail(Some(&failed));
        assert_eq!(read("speakers"), 4);
        for side in ["output", "input"] {
            for control in ["mute", "volume"] {
                let line = format!("cannot read the {side} {control}: {failed}");
                assert!(logged().contains(&line), "{line}");
            }
        }
        assert_eq!(read("speakers"), 4, "the same failures");
        assert_eq!(read("desk"), 6, "another output, the same input");
        fail(None);
        assert_eq!(read("desk"), 6, "it works again");
        fail(Some(&failed));
        assert_eq!(read("desk"), 10, "it failed again");
        setup
            .source
            .fail_lookup(AudioSide::Output, Some(failed.clone()));
        assert_eq!(read("desk"), 11, "the device's own failure says it all");
    }

    #[test]
    fn a_mute_that_could_not_be_read_is_answered_with_the_systems_error() {
        let mut setup = setup("au-mute-unread");
        give_mutes_and_desk(&setup);
        started(&mut setup);
        plug_in_mic(&setup);
        let failed = |status| {
            let step = "look up the device's mute control";
            TapError::Failed { step, status }
        };
        let read = |setup: &Setup| {
            setup.source.emit(scene(), Some("speakers"));
            drained(setup);
        };
        let keys = ["output_muted", "input_muted"];
        let errors = ["output_mute_error", "input_mute_error"];
        let status = |setup: &mut Setup| run(&mut setup.registry, STATUS, json!({})).unwrap();
        read(&setup);
        let known = status(&mut setup);
        for (key, error) in keys.iter().zip(errors) {
            assert_eq!(known[key], false);
            assert!(known.get(error).is_none(), "{known}");
        }

        for (side, status) in [(AudioSide::Output, -50), (AudioSide::Input, 7)] {
            setup.source.fail_mute_lookup(side, Some(failed(status)));
        }
        read(&setup);
        assert_eq!(
            [AudioSide::Output, AudioSide::Input].map(|side| setup.handle.device_mute(side)),
            [
                ControlState::Failed(failed(-50)),
                ControlState::Failed(failed(7))
            ]
        );
        let unread = status(&mut setup);
        for ((side, code), (key, error)) in [("output", "0xffffffce"), ("input", "0x00000007")]
            .into_iter()
            .zip(keys.iter().zip(errors))
        {
            assert!(unread[key].is_null());
            let why = unread[error].as_str().unwrap();
            assert!(why.contains(code), "{why}");
            let command = if side == "output" { MUTE_ALL } else { MIC_MUTE };
            for args in [json!({}), json!({ "muted": true })] {
                let refused = run(&mut setup.registry, command, args).unwrap_err();
                let wanted = format!("cannot read the {side} mute: {why}");
                assert_eq!(refused.message, wanted);
            }
        }
        assert!(setup.source.mute_calls().is_empty());

        for side in [AudioSide::Output, AudioSide::Input] {
            setup.source.fail_mute_lookup(side, None);
        }
        read(&setup);
        assert_eq!(status(&mut setup), known, "it works again");
        setup
            .source
            .fail_mute_lookup(AudioSide::Output, Some(failed(-50)));
        read(&setup);
        setup.registry.sync(&|_| false);
        assert_eq!(
            setup.handle.device_mute(AudioSide::Output),
            ControlState::Absent,
            "forgotten while stopped"
        );
    }

    #[test]
    fn a_volume_that_could_not_be_read_is_not_a_device_without_a_volume() {
        let mut setup = setup("au-volume-unread");
        started(&mut setup);
        let set = || setup.handle.set_device_volume(AudioSide::Output, 0.5);
        setup.source.external_volume(None);
        drained(&setup);
        assert_eq!(set(), Err("this device has no volume control".into()));

        let step = "look up the device's volume control";
        let failed = TapError::Failed { step, status: -50 };
        setup
            .source
            .fail_volume_lookup(AudioSide::Output, Some(failed.clone()));
        setup.source.external_volume(Some(0.4));
        drained(&setup);
        assert_eq!(setup.handle.device_volume(AudioSide::Output), None);
        assert_eq!(
            set(),
            Err(format!("cannot read the output volume: {failed}"))
        );

        setup.source.fail_volume_lookup(AudioSide::Output, None);
        setup.source.external_volume(Some(0.4));
        drained(&setup);
        assert_eq!(set(), Ok(0.5));
    }

    #[test]
    fn a_default_device_is_present_missing_or_failed_and_missing_while_stopped() {
        use toolcrab_platform::DefaultDevice;
        let mut setup = with_devices("au-default-device");
        plug_in_mic(&setup);
        let failed = |status| {
            let step = "find a default device";
            TapError::Failed { step, status }
        };
        let sides = |setup: &Setup| {
            [AudioSide::Output, AudioSide::Input].map(|side| setup.handle.default_device(side))
        };
        let read = |setup: &Setup, output: Option<&str>| {
            setup.source.emit(scene(), output);
            drained(setup);
            sides(setup)
        };
        let speakers = DefaultDevice::Present("speakers".into());
        let mic = DefaultDevice::Present("mic".into());
        assert_eq!(
            read(&setup, Some("speakers")),
            [speakers.clone(), mic.clone()]
        );
        assert_eq!(read(&setup, None), [DefaultDevice::Missing, mic.clone()]);

        setup.source.fail_lookup(AudioSide::Output, Some(failed(1)));
        let output_failed = DefaultDevice::Failed(failed(1));
        assert_eq!(read(&setup, Some("speakers")), [output_failed.clone(), mic]);
        setup.source.fail_lookup(AudioSide::Input, Some(failed(2)));
        let input_failed = DefaultDevice::Failed(failed(2));
        assert_eq!(
            read(&setup, Some("speakers")),
            [output_failed, input_failed.clone()],
            "each side keeps its own error"
        );
        setup.source.fail_lookup(AudioSide::Output, None);
        assert_eq!(read(&setup, Some("speakers")), [speakers, input_failed]);

        setup.registry.sync(&|_| false);
        assert_eq!(
            sides(&setup),
            [DefaultDevice::Missing, DefaultDevice::Missing],
            "forgotten while stopped"
        );
    }

    #[test]
    fn a_restart_on_another_default_output_posts_no_switch_notice() {
        let (mut setup, got) = with_notices("au-output-restart");
        setup.source.0.lock().unwrap().outputs =
            vec![device("speakers", "Speakers"), device("desk", "Desk")];
        setup.source.emit(scene(), Some("speakers"));
        wait_until("the speakers", || {
            setup.handle.outputs().1.as_deref() == Some("speakers")
        });
        setup.registry.sync(&|_| false);
        assert_eq!(
            setup.handle.outputs(),
            (Vec::new(), None),
            "forgotten while stopped"
        );
        setup.source.0.lock().unwrap().snapshot.default_output = Some("desk".to_string()).into();
        start(&mut setup);
        wait_until("the desk", || {
            setup.handle.outputs().1.as_deref() == Some("desk")
        });
        assert!(
            !got.lock()
                .unwrap()
                .iter()
                .any(|notice| notice.kind == service::OUTPUT_NOTICE),
            "the first reading after a start is no switch"
        );
    }

    /// A running feature on a device with mute and volume, whose notices are collected.
    fn with_notices(name: &str) -> (Setup, Arc<Mutex<Vec<toolcrab_core::notice::Notice>>>) {
        use toolcrab_core::notice::{Glance, Notifier};
        let notifier = Notifier::default();
        let got: Arc<Mutex<Vec<_>>> = Arc::default();
        let sink = got.clone();
        notifier.connect(Box::new(move |glance| {
            if let Glance::Notice(notice) = glance {
                sink.lock().unwrap().push(notice);
            }
        }));
        let mut setup = setup(name);
        setup.source.0.lock().unwrap().output_muted = Some(false);
        setup.source.0.lock().unwrap().output_volume = Some(0.5);
        setup.registry = Registry::default();
        let dir = setup.dir.path().to_path_buf();
        let owner: OwnerLookup = Arc::new(owners);
        let feature = AudioFeature {
            fake: Some((setup.source.clone(), owner, dir)),
            ..AudioFeature::default()
        }
        .with_notifier(notifier);
        setup.handle = feature.audio_handle();
        setup.registry.register(Box::new(feature));
        started(&mut setup);
        wait_until("first snapshot", || {
            setup.handle.output_muted() == Some(false)
        });
        (setup, got)
    }

    fn meters(
        got: &Mutex<Vec<toolcrab_core::notice::Notice>>,
    ) -> Vec<(toolcrab_core::notice::Glyph, Option<f32>)> {
        use toolcrab_core::notice::Detail;
        got.lock()
            .unwrap()
            .iter()
            .map(|notice| {
                assert_eq!(notice.kind, service::VOLUME_NOTICE);
                let level = match notice.detail {
                    Some(Detail::Meter(level)) => Some(level),
                    _ => None,
                };
                (notice.glyph, level)
            })
            .collect()
    }

    #[test]
    fn system_volume_and_mute_changes_post_a_notice_but_other_snapshots_do_not() {
        use toolcrab_core::notice::Glyph::{Speaker, SpeakerMuted};
        let (mut setup, got) = with_notices("au-notice");
        setup.source.emit(scene(), None);
        setup.source.emit(scene(), Some("speakers"));
        setup.source.emit(scene(), Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 4);
        assert!(
            meters(&got).is_empty(),
            "first state, device appearing, same state"
        );
        setup.source.external_volume(Some(0.75));
        wait_until("volume notice", || meters(&got).len() == 1);
        assert_eq!(meters(&got), [(Speaker, Some(0.75))]);
        setup.source.external_mute(Some(true));
        wait_until("mute notice", || meters(&got).len() == 2);
        assert_eq!(meters(&got)[1], (SpeakerMuted, Some(0.0)));
        run(&mut setup.registry, MUTE_ALL, json!({ "muted": false })).unwrap();
        wait_until("quick button notice", || meters(&got).len() == 3);
        assert_eq!(meters(&got)[2], (Speaker, Some(0.75)));
        setup
            .source
            .emit(vec![process(101, None, true)], Some("speakers"));
        wait_until("rows changed", || setup.handle.apps().len() == 1);
        assert_eq!(
            meters(&got).len(),
            3,
            "a process change is not a volume change"
        );
    }

    #[test]
    fn a_new_default_device_posts_no_notice() {
        let (setup, got) = with_notices("au-notice-device");
        setup.source.emit(scene(), Some("speakers"));
        setup.source.0.lock().unwrap().output_volume = Some(0.1);
        setup.source.emit(scene(), Some("headphones"));
        setup.source.external_volume(Some(0.2));
        wait_until("volume on the new device", || meters(&got).len() == 1);
        assert_eq!(meters(&got)[0].1, Some(0.2));
    }

    #[test]
    fn an_outside_change_arrives_through_the_watcher() {
        let setup = with_mute("au-mute-outside");
        setup.source.external_mute(Some(true));
        wait_until("mute key seen", || {
            setup.handle.output_muted() == Some(true)
        });
        setup.source.external_mute(None);
        setup.source.emit(scene(), Some("headphones"));
        wait_until("new device read", || setup.handle.output_muted().is_none());
        setup.source.external_mute(Some(false));
        wait_until("a device with mute again", || {
            setup.handle.output_muted() == Some(false)
        });
    }

    #[test]
    fn mute_all_and_status_need_the_feature_running() {
        let mut setup = with_mute("au-mute-stopped");
        setup.registry.sync(&|_| false);
        let status = run(&mut setup.registry, STATUS, json!({})).unwrap_err();
        let mute = run(&mut setup.registry, MUTE_ALL, json!({})).unwrap_err();
        assert!(
            status.message.contains("not running") || status.message.contains("not enabled"),
            "{}",
            status.message
        );
        assert!(
            mute.message.contains("not running") || mute.message.contains("not enabled"),
            "{}",
            mute.message
        );
        assert_eq!(setup.handle.output_muted(), None, "cleared on stop");
        assert!(
            setup
                .handle
                .mute_all(None)
                .unwrap_err()
                .contains("not running")
        );
    }

    #[test]
    fn metadata_for_the_modules_page() {
        let setup = setup("au-meta");
        let info = &setup.registry.features()[0];
        assert_eq!(
            (info.id, info.name, info.running),
            ("audio", "Per-app audio", false)
        );
        assert!(!info.description.is_empty());
    }

    #[test]
    fn list_shows_apps_only_by_default_and_all_with_all() {
        let mut setup = setup("au-list");
        started(&mut setup);
        let apps = run(&mut setup.registry, LIST, json!({})).unwrap();
        let names: Vec<&str> = apps
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Browser", "Music", "zoom.us"]);
        let all = run(&mut setup.registry, LIST, json!({ "all": true })).unwrap();
        let all_names: Vec<&str> = all
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"].as_str().unwrap())
            .collect();
        assert_eq!(all_names, ["Browser", "Music", "proc600", "zoom.us"]);
    }

    #[test]
    fn list_item_shape() {
        let mut setup = setup("au-shape");
        started(&mut setup);
        let apps = run(&mut setup.registry, LIST, json!({})).unwrap();
        assert_eq!(
            apps[0],
            json!({
                "name": "Browser", "bundle_id": "com.example.Browser", "pid": 100, "playing": true,
                "audible": null, "volume": 100, "muted": false, "balance": 0, "equalizer": "default",
                "equalizer_saved": null,
                "equalizer_bands": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                "equalizer_points": [],
                "equalizer_points_left_out": [],
                "master_left_out": false,
                "controllable": true,
                "reason": null,
            })
        );
        let zoom = &apps[2];
        assert_eq!(zoom["controllable"], false);
        assert!(zoom["reason"].as_str().unwrap().contains("call app"));
    }

    #[test]
    fn playing_filter() {
        let mut setup = setup("au-playing");
        started(&mut setup);
        let playing = run(&mut setup.registry, LIST, json!({ "playing": true })).unwrap();
        assert_eq!(playing.as_array().unwrap().len(), 1);
        assert_eq!(playing[0]["name"], "Browser");
    }

    #[test]
    fn default_volume_creates_no_tap() {
        let mut setup = setup("au-lazy");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 100 }),
        )
        .unwrap();
        run(
            &mut setup.registry,
            MUTE,
            json!({ "app": "Music", "muted": false }),
        )
        .unwrap();
        assert_eq!(setup.source.started(), Vec::<Vec<u32>>::new());
    }

    #[test]
    fn set_creates_one_tap_over_all_helpers_with_the_curve_gain() {
        let mut setup = setup("au-set");
        started(&mut setup);
        let result = run(
            &mut setup.registry,
            SET,
            json!({ "app": "com.example.Browser", "volume": 20 }),
        )
        .unwrap();
        assert_eq!(result["volume"], 20);
        assert_eq!(setup.source.taps(), [(vec![101, 102], 0.04)]);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "browser", "volume": 150 }),
        )
        .unwrap();
        assert_eq!(
            setup.source.taps(),
            [(vec![101, 102], 1.5)],
            "same tap, new gain"
        );
        assert_eq!(setup.source.started().len(), 1);
    }

    #[test]
    fn a_change_for_an_app_that_stops_playing_meanwhile_is_kept_and_reported() {
        let cases = [
            (
                SET,
                json!({ "app": "Music", "volume": 50 }),
                "volume",
                json!(50),
            ),
            (MUTE, json!({ "app": "Music" }), "muted", json!(true)),
            (
                BALANCE,
                json!({ "app": "Music", "balance": -40 }),
                "balance",
                json!(-40),
            ),
        ];
        for (name, args, field, value) in cases {
            let mut setup = setup(&format!("au-gone-{field}"));
            started(&mut setup);
            let shared = setup.handle.shared.clone();
            setup.source.0.lock().unwrap().on_start = Some(Box::new(move || {
                let rows = shared.rows().into_iter();
                shared.replace_rows(rows.filter(|row| row.name != "Music").collect());
            }));
            let changed = run(&mut setup.registry, name, args.clone()).unwrap();
            assert_eq!(
                (&changed["name"], &changed[field], &changed["playing"]),
                (&json!("Music"), &value, &json!(false)),
                "{name}"
            );
            let error = run(&mut setup.registry, name, args).unwrap_err();
            assert_eq!(
                error.message, "no app `Music` uses audio now; apps: Browser, zoom.us",
                "{name}: an app that is gone is not changed again"
            );
            setup.source.emit(scene(), Some("speakers"));
            wait_until("Music back with its setting", || {
                let apps = setup.handle.apps();
                let music = apps.iter().find(|app| app.name == "Music");
                music.is_some_and(|music| app_json(music, None, None)[field] == value)
            });
        }
    }

    #[test]
    fn mute_keeps_the_volume_and_unmute_restores_its_gain() {
        let mut setup = setup("au-mute");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 50 }),
        )
        .unwrap();
        let muted = run(&mut setup.registry, MUTE, json!({ "app": "Music" })).unwrap();
        assert_eq!(
            (muted["volume"].clone(), muted["muted"].clone()),
            (json!(50), json!(true))
        );
        assert_eq!(setup.source.taps(), [(vec![200], 0.0)]);
        run(
            &mut setup.registry,
            MUTE,
            json!({ "app": "Music", "muted": false }),
        )
        .unwrap();
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)]);
    }

    #[test]
    fn zero_mutes_an_app_a_volume_above_unmutes_and_unmuting_at_zero_brings_it_back() {
        let mut setup = setup("au-mute-at-zero");
        started(&mut setup);
        let set = |setup: &mut Setup, volume: u16| {
            let app = json!({ "app": "Music", "volume": volume });
            let changed = run(&mut setup.registry, SET, app).unwrap();
            (changed["volume"].clone(), changed["muted"].clone())
        };
        let mute = |setup: &mut Setup, muted: bool| {
            let app = json!({ "app": "Music", "muted": muted });
            let changed = run(&mut setup.registry, MUTE, app).unwrap();
            (changed["volume"].clone(), changed["muted"].clone())
        };
        assert_eq!(set(&mut setup, 60), (json!(60), json!(false)));
        assert_eq!(set(&mut setup, 0), (json!(0), json!(true)));
        assert_eq!(set(&mut setup, 0), (json!(0), json!(true)), "0 again");
        assert_eq!(mute(&mut setup, false), (json!(60), json!(false)));
        assert_eq!(setup.source.taps(), [(vec![200], 0.36)]);
        assert_eq!(mute(&mut setup, true), (json!(60), json!(true)));
        assert_eq!(
            set(&mut setup, 70),
            (json!(70), json!(false)),
            "the button's mute goes too"
        );

        let music = |setup: &Setup| {
            let app = setup
                .handle
                .apps()
                .into_iter()
                .find(|app| app.name == "Music");
            app.map(|app| (app.volume, app.muted))
        };
        setup
            .handle
            .drag_volume("com.apple.Music", 0, Some(Setting::new(90, false).level()))
            .unwrap();
        assert_eq!(music(&setup), Some((0, true)));
        setup.handle.set_muted("com.apple.Music", false).unwrap();
        assert_eq!(music(&setup), Some((90, false)), "where the drag began");
        setup.handle.reset_volume("com.apple.Music").unwrap();
        assert_eq!(music(&setup), Some((100, false)));
    }

    #[test]
    fn device_volume_db_follows_each_snapshot_and_is_none_without_one() {
        use AudioSide::*;
        let mut setup = setup("au-device-volume-db");
        setup.source.0.lock().unwrap().output_volume = Some(0.5);
        assert_eq!(
            setup.handle.device_volume_db(Output),
            None,
            "before the service runs"
        );
        start(&mut setup);
        setup.source.emit(scene(), Some("speakers"));
        wait_until("volume", || setup.handle.device_volume(Output) == Some(0.5));
        assert_eq!(setup.handle.device_volume_db(Output), None, "no dB scale");

        setup.source.0.lock().unwrap().volume_dbs = [(Output, -12.0), (Input, 3.5)].into();
        setup.source.emit(scene(), Some("speakers"));
        wait_until("dB", || {
            setup.handle.device_volume_db(Output) == Some(-12.0)
        });
        assert_eq!(setup.handle.device_volume_db(Input), Some(3.5));

        setup.source.0.lock().unwrap().volume_dbs = [(Input, -64.0)].into();
        setup.source.emit(scene(), Some("speakers"));
        wait_until("dB gone", || {
            setup.handle.device_volume_db(Output).is_none()
        });
        assert_eq!(setup.handle.device_volume_db(Input), Some(-64.0));
    }

    #[test]
    fn zero_mutes_a_device_and_unmuting_brings_its_volume_back_but_outside_changes_stay() {
        use AudioSide::*;
        let mut setup = setup("au-device-mute-at-zero");
        {
            let mut state = setup.source.0.lock().unwrap();
            state.output_volume = Some(0.4);
            state.output_muted = Some(false);
            state.inputs = vec![device("mic", "Built-in Mic")];
            state.default_input = Some("mic".into());
            state.input_volume = Some(0.5);
            state.input_muted = Some(false);
        }
        start(&mut setup);
        setup.source.emit(scene(), Some("speakers"));
        wait_until("mute states", || {
            setup.handle.output_muted() == Some(false) && setup.handle.input_muted() == Some(false)
        });
        let mic_calls = |setup: &Setup| setup.source.0.lock().unwrap().mic_calls.clone();

        assert_eq!(setup.handle.set_device_volume(Output, 0.0), Ok(0.0));
        assert_eq!(setup.handle.output_muted(), Some(true), "shown at once");
        wait_until("muted", || setup.source.mute_calls() == [true]);
        drained(&setup);
        assert_eq!(setup.handle.output_muted(), Some(true), "the echo agrees");
        assert_eq!(setup.handle.mute_all(Some(false)), Ok(false));
        assert_eq!(setup.handle.device_volume(Output), Some(0.4));
        wait_until("unmuted", || setup.source.mute_calls() == [true, false]);
        drained(&setup);
        assert_eq!(setup.handle.device_volume(Output), Some(0.4));

        assert_eq!(setup.handle.mute_all(Some(true)), Ok(true));
        assert_eq!(setup.handle.set_device_volume(Output, 0.3), Ok(0.3));
        wait_until("unmuted by a volume", || {
            setup.source.mute_calls() == [true, false, true, false]
        });
        drained(&setup);
        assert_eq!(setup.handle.output_muted(), Some(false));

        assert_eq!(
            setup
                .handle
                .drag_device_volume(Input, 0.0, setup.handle.device_level(Input)),
            Ok(0.0)
        );
        wait_until("mic muted", || mic_calls(&setup) == [true]);
        drained(&setup);
        assert_eq!(setup.handle.mic_mute(None), Ok(false));
        assert_eq!(setup.handle.device_volume(Input), Some(0.5));
        wait_until("mic unmuted", || mic_calls(&setup) == [true, false]);
        drained(&setup);

        let volume_calls = setup.source.0.lock().unwrap().volume_calls.len();
        setup.source.external_volume(Some(0.0));
        wait_until("the volume keys", || {
            setup.handle.device_volume(Output) == Some(0.0)
        });
        assert_eq!(setup.handle.output_muted(), Some(false), "not muted by us");
        setup.source.external_mute(Some(true));
        wait_until("the mute key", || setup.handle.output_muted() == Some(true));
        assert_eq!(setup.handle.mute_all(Some(false)), Ok(false));
        wait_until("unmuted", || setup.source.mute_calls().len() == 5);
        assert_eq!(
            setup.handle.device_volume(Output),
            Some(0.0),
            "nothing of ours to bring back"
        );
        assert_eq!(
            setup.source.0.lock().unwrap().volume_calls.len(),
            volume_calls,
            "outside changes set no volume"
        );
    }

    /// The speakers at 40 %, unmuted, with the service started.
    fn speakers_at_40(name: &str) -> Setup {
        let mut setup = setup(name);
        {
            let mut state = setup.source.0.lock().unwrap();
            state.outputs = vec![device("speakers", "Speakers"), device("desk", "Desk")];
            state.output_volume = Some(0.4);
            state.output_muted = Some(false);
        }
        start(&mut setup);
        setup.source.emit(scene(), Some("speakers"));
        wait_until("the mute", || setup.handle.output_muted() == Some(false));
        setup
    }

    #[test]
    fn a_device_raised_outside_after_zero_forgets_the_volume_before() {
        use AudioSide::*;
        let setup = speakers_at_40("au-device-raised-outside");
        assert_eq!(setup.handle.set_device_volume(Output, 0.0), Ok(0.0));
        wait_until("muted", || setup.source.mute_calls() == [true]);
        setup.source.external_volume(Some(0.2));
        wait_until("raised", || setup.handle.device_volume(Output) == Some(0.2));
        setup.source.external_volume(Some(0.0));
        wait_until("lowered", || {
            setup.handle.device_volume(Output) == Some(0.0)
        });
        assert_eq!(setup.handle.mute_all(Some(false)), Ok(false));
        wait_until("unmuted", || setup.source.mute_calls() == [true, false]);
        assert_eq!(setup.handle.device_volume(Output), Some(0.0));
    }

    #[test]
    fn each_device_keeps_its_own_volume_before_zero() {
        use AudioSide::*;
        let setup = speakers_at_40("au-device-own-memory");
        assert_eq!(setup.handle.set_device_volume(Output, 0.0), Ok(0.0));
        wait_until("muted", || setup.source.mute_calls() == [true]);
        setup.source.0.lock().unwrap().output_volume = Some(0.7);
        setup.source.emit(scene(), Some("desk"));
        wait_until("on the desk", || {
            setup.handle.device_volume(Output) == Some(0.7)
        });
        assert_eq!(setup.handle.set_device_volume(Output, 0.5), Ok(0.5));
        wait_until("desk unmuted", || {
            setup.source.mute_calls() == [true, false]
        });
        setup.source.0.lock().unwrap().output_volume = Some(0.0);
        setup.source.emit(scene(), Some("speakers"));
        wait_until("back on the speakers", || {
            setup.handle.device_volume(Output) == Some(0.0)
        });
        assert_eq!(setup.handle.mute_all(Some(false)), Ok(false));
        assert_eq!(
            setup.handle.device_volume(Output),
            Some(0.4),
            "the desk's change kept the speakers' 40 %"
        );
    }

    #[test]
    fn a_stale_mute_does_not_keep_a_raised_device_muted() {
        use AudioSide::*;
        let setup = speakers_at_40("au-device-stale-mute");
        assert_eq!(setup.handle.set_device_volume(Output, 0.0), Ok(0.0));
        wait_until("muted", || setup.source.mute_calls() == [true]);
        {
            let mut state = setup.source.0.lock().unwrap();
            state.output_muted = Some(false);
            state.output_volume = Some(0.1);
        }
        setup.source.emit(scene(), Some("speakers"));
        wait_until("the stale state", || {
            setup.handle.output_muted() == Some(false)
        });
        {
            let mut state = setup.source.0.lock().unwrap();
            state.output_muted = Some(true);
            state.output_volume = Some(0.0);
        }
        assert_eq!(setup.handle.set_device_volume(Output, 0.02), Ok(0.02));
        wait_until("unmuted at 2 %", || {
            setup.source.mute_calls() == [true, false]
        });
    }

    #[test]
    fn an_unmute_whose_volume_cannot_be_set_stays_muted_and_remembers() {
        use AudioSide::*;
        let setup = speakers_at_40("au-device-unmute-fails");
        assert_eq!(setup.handle.set_device_volume(Output, 0.0), Ok(0.0));
        wait_until("muted", || setup.source.mute_calls() == [true]);
        setup.source.0.lock().unwrap().volume_fails = true;
        assert_eq!(setup.handle.mute_all(Some(false)), Ok(false));
        drained(&setup);
        wait_until("the old state again", || {
            setup.handle.output_muted() == Some(true)
                && setup.handle.device_volume(Output) == Some(0.0)
        });
        assert_eq!(setup.source.mute_calls(), [true], "not unmuted at 0");
        setup.source.0.lock().unwrap().volume_fails = false;
        assert_eq!(setup.handle.mute_all(Some(false)), Ok(false));
        wait_until("unmuted", || setup.source.mute_calls() == [true, false]);
        assert_eq!(
            setup.handle.device_volume(Output),
            Some(0.4),
            "the volume before 0 was kept"
        );
    }

    #[test]
    fn a_withdrawn_app_output_answers_as_where_it_never_was() {
        let offered = Arc::new(Mutex::new(native_boost()));
        let dir = TempDir::new("au-route-withdrawn");
        let source = FakeSource::default();
        source.0.lock().unwrap().outputs =
            vec![device("speakers", "Speakers"), device("desk", "Desk")];
        let reader = offered.clone();
        let feature = AudioFeature {
            fake: Some((source.clone(), Arc::new(owners), dir.path().to_path_buf())),
            fake_capabilities: Some(Arc::new(move || *reader.lock().unwrap())),
            ..AudioFeature::default()
        };
        let handle = feature.audio_handle();
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        let mut setup = Setup {
            registry,
            source,
            handle,
            dir,
        };
        started(&mut setup);
        let to_desk = json!({ "app": "Music", "device": "desk" });
        run(&mut setup.registry, APP_OUTPUT, to_desk.clone()).unwrap();
        wait_until("on desk", || {
            setup.source.tap_outputs() == [(vec![200], "desk".to_string())]
        });
        *offered.lock().unwrap() = native_boost().with(
            toolcrab_platform::Capability::AppOutput,
            toolcrab_platform::Support::Absent,
        );
        setup.source.emit(scene(), Some("speakers"));
        wait_until("no route", || setup.source.taps().is_empty());
        let music = app_named(&setup, "com.apple.Music");
        assert_eq!(music.output, None);
        let refused = run(&mut setup.registry, APP_OUTPUT, to_desk).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported);
        assert_eq!(
            refused.message,
            format!(
                "command `{APP_OUTPUT}` is not available on this system: it needs the \
                 `app_output` capability"
            )
        );
    }

    #[test]
    fn back_to_100_removes_the_tap() {
        let mut setup = setup("au-back");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 50 }),
        )
        .unwrap();
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 100 }),
        )
        .unwrap();
        wait_until("tap removed", || setup.source.taps().is_empty());
    }

    #[test]
    fn reset_one_and_reset_all() {
        let mut setup = setup("au-reset");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 50 }),
        )
        .unwrap();
        run(&mut setup.registry, MUTE, json!({ "app": "Browser" })).unwrap();
        assert_eq!(setup.source.taps().len(), 2);
        assert_eq!(
            run(&mut setup.registry, RESET, json!({ "app": "Music" })).unwrap(),
            json!({ "reset": ["com.apple.Music"] })
        );
        wait_until("music tap removed", || setup.source.taps().len() == 1);
        assert_eq!(
            run(&mut setup.registry, RESET, json!({})).unwrap(),
            json!({ "reset": ["com.example.Browser"] })
        );
        wait_until("all taps removed", || setup.source.taps().is_empty());
        assert_eq!(
            run(&mut setup.registry, RESET, json!({})).unwrap(),
            json!({ "reset": [] })
        );
    }

    #[test]
    fn bad_apps_and_values_are_typed_errors() {
        let mut setup = setup("au-bad");
        started(&mut setup);
        let cases = [
            (
                SET,
                json!({ "app": "Spotify", "volume": 50 }),
                ErrorCode::Failed,
                "no app `Spotify` uses audio now; apps: Browser, Music, zoom.us",
            ),
            (
                SET,
                json!({ "app": "zoom.us", "volume": 50 }),
                ErrorCode::Failed,
                "zoom.us cannot be controlled: it is a call app; changing its audio can break calls",
            ),
            (
                SET,
                json!({ "app": "proc600", "volume": 50 }),
                ErrorCode::Failed,
                "no app `proc600` uses audio now; apps: Browser, Music, zoom.us",
            ),
            (
                SET,
                json!({ "app": "Music", "volume": 201 }),
                ErrorCode::InvalidArgs,
                "`volume` must be at most 200",
            ),
            (
                SET,
                json!({ "app": "Music", "volume": -1 }),
                ErrorCode::InvalidArgs,
                "`volume` must be at least 0",
            ),
            (
                SET,
                json!({ "app": "Music" }),
                ErrorCode::InvalidArgs,
                "missing required parameter `volume`",
            ),
            (
                MUTE,
                json!({ "app": "Music", "muted": "yes" }),
                ErrorCode::InvalidArgs,
                "`muted` must be true or false",
            ),
            (
                RESET,
                json!({ "app": "Spotify" }),
                ErrorCode::Failed,
                "no app `Spotify` uses audio now; apps: Browser, Music, zoom.us",
            ),
        ];
        for (name, args, code, message) in cases {
            let error = run(&mut setup.registry, name, args.clone()).unwrap_err();
            assert_eq!(
                (error.code, error.message.as_str()),
                (code, message),
                "{name} {args}"
            );
        }
        assert!(setup.source.started().is_empty(), "no tap was attempted");
    }

    #[test]
    fn daemon_with_a_bundle_id_can_be_controlled_by_bundle_id() {
        let mut setup = setup("au-daemon");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "com.example.daemon", "volume": 10 }),
        )
        .unwrap();
        assert_eq!(setup.source.taps(), [(vec![600], 0.01)]);
    }

    #[test]
    fn volume_limits_at_both_ends() {
        let mut setup = setup("au-limits");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 0 }),
        )
        .unwrap();
        assert_eq!(setup.source.taps(), [(vec![200], 0.0)]);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 200 }),
        )
        .unwrap();
        assert_eq!(setup.source.taps(), [(vec![200], 2.0)]);
    }

    #[test]
    fn failed_tap_is_reported_kept_and_not_retried_until_asked() {
        let mut setup = setup("au-fail");
        started(&mut setup);
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 7,
        }));
        let error = run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 50 }),
        )
        .unwrap_err();
        assert!(
            error.message.contains("permission is probably missing"),
            "{}",
            error.message
        );
        setup.source.emit(scene(), Some("speakers"));
        wait_until("rows again", || setup.handle.apps().len() == 4);
        assert_eq!(setup.source.started().len(), 1);
        let music = setup
            .handle
            .apps()
            .into_iter()
            .find(|a| a.name == "Music")
            .unwrap();
        assert_eq!(music.volume, 100, "the failed change was put back");
        assert!(music.reason.unwrap().contains("refused"));
        assert!(matches!(music.tap_error, Some(TapError::Refused { .. })));
        setup.source.fail_taps(None);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 60 }),
        )
        .unwrap();
        assert_eq!(setup.source.started().len(), 2);
        assert_eq!(setup.source.taps(), [(vec![200], 0.36)]);
    }

    #[test]
    fn a_failed_tap_gives_its_step_and_number_to_the_agent_and_once_to_the_log() {
        use toolcrab_core::testing::{capture_logs, logged};
        capture_logs();
        for (name, error, detail) in [
            (
                "au-detail-refused",
                TapError::Refused {
                    step: "create the refused test tap",
                    status: -50,
                },
                "(create the refused test tap, error -50)",
            ),
            (
                "au-detail-failed",
                TapError::Failed {
                    step: "run the failed test step",
                    status: 0x8889_0004_u32 as i32,
                },
                "could not run the failed test step (error 0x88890004)",
            ),
        ] {
            let mut setup = setup(name);
            started(&mut setup);
            setup.source.fail_taps(Some(error));
            let args = json!({ "app": "Music", "volume": 50 });
            let answer = run(&mut setup.registry, SET, args).unwrap_err();
            assert!(answer.message.contains(detail), "{}", answer.message);
            let mut apps = setup.handle.apps().into_iter();
            let music = apps.find(|app| app.name == "Music").unwrap();
            let listed = commands::app_json(&music, None, None);
            let reason = listed["reason"].as_str().unwrap();
            assert!(reason.contains(detail), "{reason}");
            setup.source.emit(scene(), Some("speakers"));
            drained(&setup);
            let lines = logged();
            let ours = lines.iter().filter(|line| line.contains(detail));
            assert_eq!(ours.count(), 1, "{detail}");
        }
    }

    #[test]
    fn audio_capture_allowed_after_the_notice_clears_it_without_another_change() {
        let mut setup = setup("au-refused-allowed");
        started(&mut setup);
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        let _ = run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 50 }),
        );
        let refused = || {
            setup
                .handle
                .apps()
                .into_iter()
                .any(|a| a.name == "Music" && a.tap_error.is_some())
        };
        assert!(refused());
        setup.handle.retry_refused_for(Duration::from_secs(5));
        wait_until("tried again while allowing", || meter_tries(&setup) >= 1);
        drained(&setup);
        assert!(refused(), "still refused: the notice stays");
        assert_eq!(
            setup.source.started().len(),
            1,
            "with a meter, not a volume tap"
        );
        setup.source.fail_taps(None);
        wait_until("allowed: the notice clears", || !refused());
    }

    #[test]
    fn helper_appearing_rebuilds_and_app_quitting_removes_the_tap() {
        let mut setup = setup("au-churn");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Browser", "volume": 50 }),
        )
        .unwrap();
        let mut more = scene();
        more.push(process(103, None, true));
        setup.source.emit(more, Some("speakers"));
        wait_until("rebuilt tap", || {
            setup.source.taps() == [(vec![101, 102, 103], 0.25)]
        });
        let without_browser: Vec<AudioProcess> = scene()
            .into_iter()
            .filter(|p| !(100..=103).contains(&p.pid.0))
            .collect();
        setup.source.emit(without_browser, Some("speakers"));
        wait_until("tap removed on quit", || setup.source.taps().is_empty());
        setup.source.emit(scene(), Some("speakers"));
        wait_until("tap again", || {
            setup.source.taps() == [(vec![101, 102], 0.25)]
        });
    }

    #[test]
    fn output_change_rebuilds_and_no_output_removes() {
        let mut setup = setup("au-output");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 50 }),
        )
        .unwrap();
        setup.source.emit(scene(), Some("headphones"));
        wait_until("rebuilt", || {
            setup.source.started().len() == 2 && setup.source.taps().len() == 1
        });
        setup.source.emit(scene(), None);
        wait_until("removed", || setup.source.taps().is_empty());
    }

    #[test]
    fn stop_removes_every_tap_and_empties_the_list() {
        let mut setup = setup("au-stop");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 50 }),
        )
        .unwrap();
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Browser", "volume": 150 }),
        )
        .unwrap();
        setup.registry.sync(&|_| false);
        assert!(setup.source.taps().is_empty());
        assert_eq!(setup.handle.apps(), Vec::new());
        assert_eq!(setup.source.0.lock().unwrap().watches, 0);
    }

    #[test]
    fn volumes_are_remembered_across_a_restart_and_defaults_are_not_stored() {
        let mut setup = setup("au-persist");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 30 }),
        )
        .unwrap();
        run(&mut setup.registry, MUTE, json!({ "app": "Browser" })).unwrap();
        run(
            &mut setup.registry,
            MUTE,
            json!({ "app": "Browser", "muted": false }),
        )
        .unwrap();
        let saved: Value =
            serde_json::from_slice(&std::fs::read(setup.dir.path().join("volumes.json")).unwrap())
                .unwrap();
        assert_eq!(
            saved,
            json!({ "version": 1, "apps": { "com.apple.Music": { "volume": 30, "muted": false } } })
        );
        setup.registry.sync(&|_| false);
        started(&mut setup);
        wait_until("tap from the stored volume", || {
            setup.source.taps() == [(vec![200], 0.09)]
        });
    }

    #[test]
    fn levels_and_audible_appear_for_tapped_apps_only() {
        let mut setup = setup("au-levels");
        started(&mut setup);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 50 }),
        )
        .unwrap();
        let meter = setup.source.0.lock().unwrap().taps[0].1.clone();
        meter.record(0.8, 0.2, Instant::now());
        let apps = run(&mut setup.registry, LIST, json!({})).unwrap();
        let music = apps
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "Music")
            .unwrap()
            .clone();
        assert_eq!(music["audible"], true);
        assert_eq!(music["level"], json!({ "input": 0.8f32, "output": 0.2f32 }));
        let browser = apps
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "Browser")
            .unwrap()
            .clone();
        assert_eq!(browser["audible"], Value::Null);
        assert!(browser.get("level").is_none());
    }

    #[test]
    fn disabled_feature_reports_not_running() {
        let mut setup = setup("au-off");
        assert!(setup.registry.sync(&|_| false).is_empty());
        assert_eq!(
            run(&mut setup.registry, LIST, json!({})).unwrap_err().code,
            ErrorCode::FeatureNotRunning
        );
    }

    pub(crate) fn saved_file(dir: &TempDir) -> Option<Value> {
        let bytes = std::fs::read(dir.path().join("volumes.json")).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// A setup whose volumes file already holds Music at 30 % and Browser at 50 %, as after a
    /// restart, with taps failing with `error` from the start.
    fn saved_volumes_failing(name: &str, error: TapError) -> Setup {
        let setup = setup(name);
        std::fs::write(
            setup.dir.path().join("volumes.json"),
            r#"{"version":1,"apps":{"com.apple.Music":{"volume":30,"muted":false},"com.example.Browser":{"volume":50,"muted":false}}}"#,
        )
        .unwrap();
        setup.source.fail_taps(Some(error));
        setup
    }

    fn starts_on(setup: &Setup, pids: &[u32]) -> usize {
        setup
            .source
            .started()
            .iter()
            .filter(|started| *started == pids)
            .count()
    }

    #[test]
    fn a_saved_volume_heals_when_its_failure_goes_away() {
        let mut setup = saved_volumes_failing("au-heal", TapError::ProcessesGone);
        started(&mut setup);
        wait_until("first try", || starts_on(&setup, &[200]) == 1);
        assert!(setup.source.taps().is_empty());
        setup.source.fail_taps(None);
        let healed = Instant::now();
        wait_until_within("healed", Duration::from_secs(3), || {
            setup.source.taps().len() == 2
        });
        assert!(
            healed.elapsed() < Duration::from_millis(1500),
            "{:?}",
            healed.elapsed()
        );
        let mut taps = setup.source.taps();
        taps.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(taps, [(vec![101, 102], 0.25), (vec![200], 0.09)]);
        let music = setup
            .handle
            .apps()
            .into_iter()
            .find(|a| a.name == "Music")
            .unwrap();
        assert_eq!(
            (music.volume, music.tap_error),
            (30, None),
            "the saved volume stays"
        );
        nothing_scheduled(&setup, "healed: no more tries");
        assert_eq!(setup.source.taps().len(), 2, "no duplicate taps");
        assert_eq!(starts_on(&setup, &[200]), 2, "tried twice in all");
    }

    #[test]
    fn a_saved_volume_comes_back_once_the_sound_server_answers_again() {
        let failed = TapError::Failed {
            step: "read the app's streams",
            status: 111,
        };
        let mut setup = saved_volumes_failing("au-heal-server", failed.clone());
        started(&mut setup);
        let shown = || {
            let mut apps = setup.handle.apps().into_iter();
            let music = apps.find(|app| app.name == "Music").unwrap();
            (music.volume, music.tap_error)
        };
        wait_until("the failure shows", || {
            shown() == (30, Some(failed.clone()))
        });
        setup.source.fail_taps(None);
        wait_until_within("healed", Duration::from_secs(3), || shown() == (30, None));
        assert!(setup.source.taps().contains(&(vec![200], 0.09)));
    }

    #[test]
    fn a_healable_failure_backs_off_between_tries() {
        let mut setup = saved_volumes_failing("au-backoff", TapError::NoOutputDevice);
        started(&mut setup);
        // The gaps are measured between the tries themselves, as the fake saw them: the test
        // notices a try only at its next poll, which under load is late.
        wait_until_within("three tries", Duration::from_secs(8), || {
            starts_on(&setup, &[200]) == 3
        });
        let at = setup.source.started_at(&[200]);
        let gap = at[1] - at[0];
        assert!(
            gap >= Duration::from_millis(900) && gap < Duration::from_millis(1500),
            "{gap:?}"
        );
        let gap = at[2] - at[1];
        assert!(
            gap >= Duration::from_millis(1900) && gap < Duration::from_millis(2600),
            "{gap:?}"
        );
    }

    #[test]
    fn a_refused_tap_is_not_retried_until_the_user_changes_it() {
        let mut setup = saved_volumes_failing(
            "au-refused",
            TapError::Refused {
                step: "create the tap",
                status: 1,
            },
        );
        started(&mut setup);
        wait_until("first try", || starts_on(&setup, &[200]) == 1);
        nothing_scheduled(&setup, "refused: no try is due");
        assert_eq!(starts_on(&setup, &[200]), 1, "no retry loop");
        assert!(setup.handle.apps().iter().any(|a| a.name == "Music"
            && matches!(a.tap_error, Some(TapError::Refused { .. }))));
        setup.source.fail_taps(None);
        setup.handle.set_volume("com.apple.Music", 40).unwrap();
        wait_until("retried on the user's change", || {
            setup.source.taps().contains(&(vec![200], 0.16))
        });
    }

    #[test]
    fn a_saved_volume_is_tried_once_without_an_audio_thread() {
        let mut setup = saved_volumes_failing("au-no-thread", TapError::NoAudioThread);
        started(&mut setup);
        wait_until("first try", || starts_on(&setup, &[200]) == 1);
        nothing_scheduled(&setup, "no retry can help");
        assert_eq!(starts_on(&setup, &[200]), 1);
        let shown = || {
            let mut apps = setup.handle.apps().into_iter();
            let music = apps.find(|app| app.name == "Music").unwrap();
            (music.volume, music.tap_error)
        };
        assert_eq!(shown(), (30, Some(TapError::NoAudioThread)));
        setup.handle.set_volume(MUSIC, 40).unwrap();
        wait_until("tried on the user's change", || {
            starts_on(&setup, &[200]) == 2
        });
        nothing_scheduled(&setup, "and only once");
    }

    #[test]
    fn a_duck_tap_is_tried_once_without_an_audio_thread() {
        let (setup, ducking) = ducked_at_once("au-duck-no-thread");
        setup.source.fail_taps(Some(TapError::NoAudioThread));
        ducking.set(Some(0.2));
        wait_until("tried", || starts_on(&setup, BROWSER) == 1);
        nothing_scheduled(&setup, "no retry can help");
        assert_eq!(starts_on(&setup, BROWSER), 1);
        assert_eq!(app_named(&setup, "com.example.Browser").tap_error, None);
    }

    #[test]
    fn a_route_is_tried_once_without_an_audio_thread() {
        let setup = with_devices("au-route-no-thread");
        setup.handle.set_volume(MUSIC, 50).unwrap();
        wait_until("the volume", || starts_on(&setup, &[200]) == 1);
        drained(&setup);
        setup.source.fail_taps(Some(TapError::NoAudioThread));
        let _ = setup.handle.set_app_output(MUSIC, Some("desk"));
        wait_until("the default tried too", || starts_on(&setup, &[200]) == 3);
        nothing_scheduled(&setup, "no retry can help");
        assert_eq!(starts_on(&setup, &[200]), 3, "volume, desk, default");
    }

    #[test]
    fn a_meter_is_tried_once_without_an_audio_thread() {
        let mut setup = setup("au-meter-no-thread");
        start(&mut setup);
        setup.source.fail_taps(Some(TapError::NoAudioThread));
        setup.source.emit(loud_scene(), Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 4);
        setup.handle.keep_metering();
        drained(&setup);
        nothing_scheduled(&setup, "no retry can help");
        assert_eq!(meter_tries(&setup), 2, "once for each playing app");
    }

    #[test]
    fn a_new_target_is_tried_at_once_despite_the_backoff() {
        let mut setup = saved_volumes_failing("au-heal-target", TapError::ProcessesGone);
        started(&mut setup);
        wait_until("first browser try", || starts_on(&setup, &[101, 102]) == 1);
        let mut moved = scene();
        moved.push(process(103, None, true));
        let changed = Instant::now();
        setup.source.emit(moved, Some("speakers"));
        wait_until("new target tried", || {
            starts_on(&setup, &[101, 102, 103]) == 1
        });
        assert!(
            changed.elapsed() < Duration::from_millis(500),
            "{:?}",
            changed.elapsed()
        );
    }

    #[test]
    fn ui_path_changes_the_gain_live_and_saves_later_once() {
        let mut setup = setup("au-ui-save");
        started(&mut setup);
        setup.handle.set_volume("com.apple.Music", 50).unwrap();
        // The service's own view of the tap: the fake records it a moment earlier.
        wait_until("tap", || setup.handle.has_taps());
        for volume in [60, 70, 80, 90, 120] {
            setup.handle.set_volume("com.apple.Music", volume).unwrap();
        }
        assert_eq!(
            setup.source.taps(),
            [(vec![200], 1.2)],
            "the gain follows at once"
        );
        assert_eq!(
            saved_file(&setup.dir),
            None,
            "nothing written during the drag"
        );
        wait_until("debounced save", || saved_file(&setup.dir).is_some());
        assert_eq!(
            saved_file(&setup.dir).unwrap(),
            json!({ "version": 1, "apps": { "com.apple.Music": { "volume": 120, "muted": false } } })
        );
    }

    #[test]
    fn ui_path_returns_at_once_and_a_failed_tap_reverts_the_row() {
        let mut setup = setup("au-ui-fail");
        started(&mut setup);
        setup.handle.set_volume("com.apple.Music", 40).unwrap();
        wait_until("first tap", || setup.source.taps().len() == 1);
        setup.handle.reset(Some("com.apple.Music")).unwrap();
        wait_until("tap removed", || setup.source.taps().is_empty());
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        let started_at = Instant::now();
        setup.handle.set_muted("com.apple.Music", true).unwrap();
        assert!(
            started_at.elapsed() < Duration::from_millis(500),
            "did not wait"
        );
        wait_until("failure shown", || {
            setup
                .handle
                .apps()
                .iter()
                .any(|a| a.name == "Music" && a.tap_error.is_some())
        });
        let music = setup
            .handle
            .apps()
            .into_iter()
            .find(|a| a.name == "Music")
            .unwrap();
        assert_eq!(
            (music.volume, music.muted),
            (100, false),
            "back to the value before the change"
        );
    }

    #[test]
    fn ui_reset_all_and_saved_count() {
        let mut setup = setup("au-ui-reset");
        started(&mut setup);
        assert_eq!(setup.handle.saved_count(), 0);
        setup.handle.set_volume("com.apple.Music", 30).unwrap();
        setup.handle.set_muted("com.example.Browser", true).unwrap();
        assert_eq!(setup.handle.saved_count(), 2);
        assert!(
            setup.handle.set_volume("us.zoom.xos", 30).is_err(),
            "denied apps stay denied"
        );
        wait_until("two taps", || setup.source.taps().len() == 2);
        assert!(setup.handle.has_taps());
        setup.handle.reset_volumes();
        assert_eq!(setup.handle.saved_count(), 0);
        wait_until("no taps", || setup.source.taps().is_empty());
        assert!(!setup.handle.has_taps());
        let saved = saved_file(&setup.dir);
        assert!(
            saved.is_none_or(|saved| saved["apps"].as_object().is_none_or(|apps| apps.is_empty())),
            "nothing left to remember"
        );
    }

    #[test]
    fn ui_reset_all_keeps_each_equalizer_and_counts_only_what_it_changes() {
        let mut setup = setup("au-ui-reset-eq");
        started(&mut setup);
        setup
            .handle
            .set_equalizer("com.example.Browser", EqPreset::Rock.into())
            .unwrap();
        assert_eq!(setup.handle.saved_count(), 0, "an equalizer alone");
        let curve = [3, 0, 0, -2, 0, 0, 0, 0, 0, 6];
        setup.handle.set_volume("com.apple.Music", 40).unwrap();
        setup.handle.set_balance("com.apple.Music", -30).unwrap();
        setup
            .handle
            .set_equalizer_bands("com.apple.Music", &curve)
            .unwrap();
        assert_eq!(setup.handle.saved_count(), 1);
        wait_until("two taps", || setup.source.taps().len() == 2);

        setup.handle.reset_volumes();
        assert_eq!(setup.handle.saved_count(), 0);
        let music = app_named(&setup, "com.apple.Music");
        assert_eq!((music.volume, music.muted, music.balance), (100, false, 0));
        assert_eq!(music.equalizer, EqChoice::Custom, "the choice stays");
        assert_eq!(
            music.equalizer_bands,
            curve.map(|db| db as i8),
            "and the curve"
        );
        let browser = app_named(&setup, "com.example.Browser");
        assert_eq!(browser.equalizer, EqPreset::Rock.into(), "untouched");
        drained(&setup);
        let played: Vec<_> = setup
            .source
            .tap_equalizers()
            .into_iter()
            .map(|(pids, _, gains)| (pids, gains))
            .collect();
        let own = toolcrab_platform::equalizer::EqGains(curve.map(|db| db as f32)).into();
        assert!(played.contains(&(vec![200], own)), "{played:?}");
        assert_eq!(
            played.len(),
            2,
            "both taps play their equalizer: {played:?}"
        );
        assert_eq!(
            setup
                .source
                .tap_balances()
                .iter()
                .find(|(pids, ..)| *pids == [200])
                .unwrap()
                .1,
            1.0
        );
    }

    /// One second of input buffers at 48 kHz whose last frames are zeros after sound.
    fn starve(meter: &TapMeter) {
        let mut buffer = vec![0.25f32; 1024];
        buffer[1016..].fill(0.0);
        for _ in 0..94 {
            meter.note_input(&buffer, 2);
        }
    }

    #[test]
    fn a_starved_tap_is_rebuilt_at_most_once_a_minute_and_alone() {
        let mut setup = setup("au-starved");
        started(&mut setup);
        setup.handle.set_volume("com.apple.Music", 30).unwrap();
        setup.handle.set_muted("com.example.Browser", true).unwrap();
        wait_until("two taps", || setup.source.taps().len() == 2);
        let mut before = setup.source.taps();
        before.sort_by(|a, b| a.0.cmp(&b.0));
        let browser = before
            .iter()
            .find(|(pids, _)| *pids != [200])
            .unwrap()
            .0
            .clone();
        let starts = |pids: &[u32]| setup.source.started_at(pids).len();
        assert_eq!((starts(&[200]), starts(&browser)), (1, 1));

        let old = setup.source.tap_meter(&[200]);
        starve(&old);
        wait_until("rebuilt", || starts(&[200]) == 2);
        drained(&setup);
        let new = setup.source.tap_meter(&[200]);
        assert!(!Arc::ptr_eq(&old, &new), "a new tap");
        let mut after = setup.source.taps();
        after.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(after, before, "the same taps at the same gains");

        starve(&new);
        let shared = &setup.handle.shared;
        let checked = shared.starved_checks();
        wait_until("a whole check of the starved tap", || {
            shared.starved_checks() >= checked + 2
        });
        assert!(!new.take_starved_run(), "the check saw the starved run");
        assert_eq!(starts(&[200]), 2, "not again within a minute");
        assert_eq!(starts(&browser), 1, "the other app's tap is untouched");
        assert!(Arc::ptr_eq(&new, &setup.source.tap_meter(&[200])));
    }

    #[test]
    fn messages_do_not_make_the_starved_check_run_more_often() {
        const POLL: Duration = Duration::from_millis(20);
        let mut setup = setup("au-starved-poll");
        started(&mut setup);
        setup.handle.set_volume(MUSIC, 30).unwrap();
        drained(&setup);
        starve(&setup.source.tap_meter(&[200]));
        wait_until("rebuilt", || setup.source.started_at(&[200]).len() == 2);
        drained(&setup);
        // Not rebuilt again within a minute, so from here a check only takes the starved run.
        let meter = setup.source.tap_meter(&[200]);
        let began = Instant::now();
        let mut checks = 0;
        for _ in 0..200 {
            starve(&meter);
            // The second answer comes after the loop has gone round once.
            drained(&setup);
            drained(&setup);
            if !meter.take_starved_run() {
                checks += 1;
            }
        }
        let polls = began.elapsed().as_millis() / POLL.as_millis();
        // One more for each end of the time measured.
        assert!(checks <= polls + 2, "{checks} checks in {polls} polls");
    }

    #[test]
    fn the_starved_check_alone_gives_no_notice_before_the_save_is_due() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let mut setup = setup("au-starved-quiet-wait");
        started(&mut setup);
        let watching = Arc::new(AtomicBool::new(false));
        let early = Arc::new(AtomicUsize::new(0));
        let saved = setup.dir.path().join("volumes.json");
        setup.handle.on_change({
            let (watching, early) = (watching.clone(), early.clone());
            move || {
                if watching.load(Ordering::SeqCst) && !saved.exists() {
                    early.fetch_add(1, Ordering::SeqCst);
                }
            }
        });
        setup.handle.set_volume(MUSIC, 50).unwrap();
        drained(&setup);
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)]);
        watching.store(true, Ordering::SeqCst);
        wait_until("saved", || saved_volume(&setup, MUSIC) == Some(50));
        drained(&setup);
        assert_eq!(early.load(Ordering::SeqCst), 0, "notices before the save");
    }

    #[test]
    fn where_a_handover_is_heard_an_unneeded_tap_stays_until_its_app_was_quiet_a_while() {
        let mut setup = setup("au-linger");
        setup.source.0.lock().unwrap().handover_gap = true;
        start(&mut setup);
        setup.source.emit(loud_scene(), Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 4);
        setup.handle.set_volume("com.apple.Music", 40).unwrap();
        wait_until("tap", || setup.source.taps().len() == 1);
        setup.handle.reset(Some("com.apple.Music")).unwrap();
        drained(&setup);
        assert_eq!(setup.source.taps(), [(vec![200], 1.0)], "stays at 100 %");
        let music = app_named(&setup, "com.apple.Music");
        assert_eq!((music.volume, music.muted), (100, false), "shown at 100 %");
        assert_eq!((music.tap_error, music.reason), (None, None), "no error");
        assert_eq!(setup.handle.saved_count(), 0, "nothing remembered");

        setup.handle.set_volume("com.apple.Music", 60).unwrap();
        drained(&setup);
        assert_eq!(
            setup.source.taps(),
            [(vec![200], 0.36)],
            "the same tap again"
        );
        assert_eq!(setup.source.started().len(), 1);
        setup.handle.reset(Some("com.apple.Music")).unwrap();
        drained(&setup);

        let mut paused = loud_scene();
        paused[2] = process(200, None, false);
        let quiet = Instant::now();
        setup.source.emit(paused.clone(), Some("speakers"));
        drained(&setup);
        assert_eq!(
            setup.source.taps().len(),
            1,
            "still there just after the pause"
        );
        wait_until("gone after the hold", || setup.source.taps().is_empty());
        assert!(
            quiet.elapsed() >= service::LINGER_HOLD,
            "{:?}",
            quiet.elapsed()
        );
        assert_eq!(setup.source.started().len(), 1, "never made again");
    }

    #[test]
    fn a_lingering_tap_goes_when_the_output_moves_or_the_module_stops() {
        let mut setup = setup("au-linger-moves");
        setup.source.0.lock().unwrap().handover_gap = true;
        start(&mut setup);
        setup.source.emit(loud_scene(), Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 4);
        setup.handle.set_volume("com.apple.Music", 40).unwrap();
        wait_until("tap", || setup.source.taps().len() == 1);
        setup.handle.reset(Some("com.apple.Music")).unwrap();
        drained(&setup);
        assert_eq!(setup.source.taps().len(), 1, "lingers");
        setup.source.emit(loud_scene(), Some("headphones"));
        wait_until("gone, not rebuilt", || setup.source.taps().is_empty());
        assert_eq!(setup.source.started().len(), 1);

        setup.handle.set_volume("com.apple.Music", 40).unwrap();
        wait_until("tap", || setup.source.taps().len() == 1);
        setup.handle.reset(Some("com.apple.Music")).unwrap();
        drained(&setup);
        assert_eq!(setup.source.taps().len(), 1, "lingers");
        setup.registry.sync(&|_| false);
        wait_until("gone with the module", || setup.source.taps().is_empty());
    }

    fn app_named(setup: &Setup, key: &str) -> AudioApp {
        setup
            .handle
            .apps()
            .into_iter()
            .find(|app| app.key().as_deref() == Some(key))
            .unwrap()
    }

    #[test]
    fn call_apps_are_controlled_only_while_allowed_and_go_back_untouched() {
        let mut setup = setup("au-call-apps");
        started(&mut setup);
        assert!(!setup.handle.call_apps_allowed(), "off by default");
        let zoom = app_named(&setup, "us.zoom.xos");
        assert!(!zoom.controllable);
        assert_eq!(zoom.denial, Some(service::Denial::CallApp));
        assert!(zoom.reason.unwrap().contains("call app"));
        assert!(
            run(
                &mut setup.registry,
                SET,
                json!({ "app": "zoom.us", "volume": 30 })
            )
            .unwrap_err()
            .message
            .contains("call app")
        );

        setup.handle.set_call_apps_allowed(true);
        let zoom = app_named(&setup, "us.zoom.xos");
        assert!(zoom.controllable);
        assert_eq!((zoom.denial, zoom.reason), (None, None));
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "zoom.us", "volume": 30 }),
        )
        .unwrap();
        run(&mut setup.registry, MUTE, json!({ "app": "us.zoom.xos" })).unwrap();
        setup.handle.set_volume("com.apple.Music", 50).unwrap();
        wait_until("zoom and music tapped", || {
            setup.source.taps().contains(&(vec![520], 0.0)) && setup.source.taps().len() == 2
        });
        let zoom = app_named(&setup, "us.zoom.xos");
        assert_eq!((zoom.volume, zoom.muted), (30, true));

        setup.handle.set_call_apps_allowed(false);
        wait_until("only the zoom tap removed", || {
            setup.source.taps() == [(vec![200], 0.25)]
        });
        let zoom = app_named(&setup, "us.zoom.xos");
        assert!(!zoom.controllable);
        assert_eq!(
            (zoom.volume, zoom.muted, zoom.balance, zoom.output),
            (100, false, 0, None),
            "shown as the system plays it"
        );
        assert_eq!(setup.handle.saved_count(), 2, "the saved value is kept");
        assert!(
            run(&mut setup.registry, MUTE, json!({ "app": "us.zoom.xos" }))
                .unwrap_err()
                .message
                .contains("call app")
        );

        setup.handle.set_call_apps_allowed(true);
        wait_until("zoom tapped again with its saved value", || {
            setup.source.taps().contains(&(vec![520], 0.0))
        });
        let zoom = app_named(&setup, "us.zoom.xos");
        assert_eq!((zoom.volume, zoom.muted), (30, true));
    }

    #[test]
    fn allowing_call_apps_leaves_other_denials_in_place() {
        let mut setup = setup("au-call-apps-others");
        start(&mut setup);
        let mut processes = scene();
        processes.push(process(700, None, true));
        processes.push(process(800, Some("com.apple.logic10"), true));
        setup.source.emit(processes, Some("speakers"));
        wait_until("rows", || setup.handle.apps().len() == 6);
        setup.handle.set_call_apps_allowed(true);
        let apps = setup.handle.apps();
        let no_bundle = apps.iter().find(|app| app.app_id.is_none()).unwrap();
        assert_eq!(no_bundle.denial, Some(service::Denial::NoBundle));
        assert!(!no_bundle.controllable);
        let logic = app_named(&setup, "com.apple.logic10");
        assert_eq!(logic.denial, Some(service::Denial::ProAudio));
        assert!(
            run(
                &mut setup.registry,
                SET,
                json!({ "app": "com.apple.logic10", "volume": 30 })
            )
            .unwrap_err()
            .message
            .contains("music production")
        );
        assert!(app_named(&setup, "us.zoom.xos").controllable);
        assert!(
            setup.source.taps().is_empty(),
            "nothing tapped by the switch alone"
        );
    }

    #[test]
    fn allow_call_apps_is_off_by_default_and_survives_a_save_and_load() {
        let dir = TempDir::new("au-call-apps-setting");
        let path = dir.path().join("config.toml");
        let read = |settings: &toolcrab_core::Settings| {
            settings
                .section::<AudioSettings>("audio")
                .map(|section| section.allow_call_apps)
        };
        let mut settings = toolcrab_core::Settings::default();
        assert!(!read(&settings).unwrap(), "off without a section");
        settings.set_key("audio", "listen_mic", true);
        assert!(!read(&settings).unwrap(), "off when the key is missing");
        settings.set_key("audio", "allow_call_apps", true);
        settings.save(&path).unwrap();
        let loaded = toolcrab_core::Settings::load(&path).unwrap();
        assert!(read(&loaded).unwrap());
        assert!(
            loaded.section::<AudioSettings>("audio").unwrap().listen_mic,
            "the other keys kept"
        );
        settings.set_key("audio", "allow_call_apps", false);
        settings.save(&path).unwrap();
        assert!(!read(&toolcrab_core::Settings::load(&path).unwrap()).unwrap());
        settings.set_key("audio", "allow_call_apps", 1);
        assert!(
            read(&settings).is_err(),
            "not a bool: the caller uses the default"
        );
    }

    /// `setup` on a system offering `capabilities`, Music saved at 150 % as after a restart.
    fn boosted_music(name: &str, capabilities: toolcrab_platform::Capabilities) -> Setup {
        saved_music(name, r#"{"volume":150,"muted":false}"#, capabilities)
    }

    /// A setup whose volumes file holds Music's `entry` (JSON), on a system with `capabilities`.
    fn saved_music(
        name: &str,
        entry: &str,
        capabilities: toolcrab_platform::Capabilities,
    ) -> Setup {
        let file = format!(r#"{{"version":1,"apps":{{"com.apple.Music":{entry}}}}}"#);
        saved_setup(name, &file, capabilities)
    }

    /// A setup whose volumes file is `file`, on a system with `capabilities`.
    pub(crate) fn saved_setup(
        name: &str,
        file: &str,
        capabilities: toolcrab_platform::Capabilities,
    ) -> Setup {
        let dir = TempDir::new(name);
        std::fs::write(dir.path().join("volumes.json"), file).unwrap();
        let source = FakeSource::default();
        let owner: OwnerLookup = Arc::new(owners);
        let feature = AudioFeature {
            fake: Some((source.clone(), owner, dir.path().to_path_buf())),
            fake_capabilities: Some(Arc::new(move || capabilities)),
            ..AudioFeature::default()
        };
        let handle = feature.audio_handle();
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        Setup {
            registry,
            source,
            handle,
            dir,
        }
    }

    #[test]
    fn a_boost_behind_the_switch_plays_at_most_100_until_allowed_and_keeps_the_saved_volume() {
        let mut setup = boosted_music("au-boost-switch", toolcrab_platform::Capabilities::ALL);
        started(&mut setup);
        assert!(!setup.handle.boost_allowed(), "off by default");
        assert_eq!(setup.handle.max_volume(), 100);
        assert_eq!(app_named(&setup, "com.apple.Music").volume, 100);
        assert!(
            setup.source.taps().iter().all(|(_, gain)| *gain == 1.0),
            "played at gain 1.0: {:?}",
            setup.source.taps()
        );
        let error = run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 150 }),
        )
        .unwrap_err();
        assert!(
            error.message.contains("at most 100")
                && error.message.contains("audio.boost_above_100"),
            "{error}"
        );
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Browser", "volume": 50 }),
        )
        .unwrap();
        assert_eq!(
            saved_file(&setup.dir).unwrap()["apps"]["com.apple.Music"]["volume"],
            150,
            "a save while off keeps the saved 150"
        );

        setup.handle.set_boost_allowed(true);
        assert_eq!(setup.handle.max_volume(), 200);
        wait_until("music boosted", || {
            setup.source.taps().contains(&(vec![200], 1.5))
        });
        assert_eq!(app_named(&setup, "com.apple.Music").volume, 150);
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 160 }),
        )
        .unwrap();

        setup.handle.set_boost_allowed(false);
        wait_until("music back at 100 %", || {
            setup
                .source
                .taps()
                .iter()
                .all(|(pids, gain)| pids != &[200] || *gain == 1.0)
        });
        assert_eq!(app_named(&setup, "com.apple.Music").volume, 100);
    }

    #[test]
    fn a_boost_not_in_effect_reaches_the_row_only_above_100_and_clears_when_it_recovers() {
        let mut setup = boosted_music("au-boost-problem", native_boost());
        started(&mut setup);
        wait_until("music boosted", || {
            setup.source.taps() == [(vec![200], 1.5)]
        });
        let meter = setup.source.tap_meter_on(&[200]);
        meter.set_boost_problem(Some(toolcrab_platform::BoostProblem::Helper));
        let music = app_named(&setup, "com.apple.Music");
        assert_eq!(
            music.boost_problem,
            Some(crate::service::ReplayProblem {
                lost: crate::service::Lost::Boost,
                why: toolcrab_platform::BoostProblem::Helper,
            })
        );
        assert!(music.controllable, "still controlled up to 100 %");
        assert_eq!(
            music.reason.as_deref(),
            Some("plays at 100 %: its sound comes from a helper process")
        );
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 90 }),
        )
        .unwrap();
        let music = app_named(&setup, "com.apple.Music");
        assert_eq!((music.boost_problem, music.reason), (None, None), "at 90 %");
        run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 150 }),
        )
        .unwrap();
        let meter = setup.source.tap_meter_on(&[200]);
        meter.set_boost_problem(Some(toolcrab_platform::BoostProblem::CaptureFailed));
        assert!(app_named(&setup, "com.apple.Music").boost_problem.is_some());
        meter.set_boost_problem(None);
        assert_eq!(
            app_named(&setup, "com.apple.Music").boost_problem,
            None,
            "the retry worked"
        );
    }

    #[test]
    fn without_a_boost_switch_the_range_stays_200_whatever_it_says() {
        let mut setup = boosted_music("au-boost-native", native_boost());
        started(&mut setup);
        for allowed in [false, true, false] {
            setup.handle.set_boost_allowed(allowed);
            assert_eq!(setup.handle.max_volume(), 200, "allowed: {allowed}");
            wait_until("music boosted", || {
                setup.source.taps() == [(vec![200], 1.5)]
            });
            assert_eq!(app_named(&setup, "com.apple.Music").volume, 150);
            run(
                &mut setup.registry,
                SET,
                json!({ "app": "Music", "volume": 200 }),
            )
            .unwrap();
            run(
                &mut setup.registry,
                SET,
                json!({ "app": "Music", "volume": 150 }),
            )
            .unwrap();
        }
        let error = run(
            &mut setup.registry,
            SET,
            json!({ "app": "Music", "volume": 201 }),
        )
        .unwrap_err();
        assert_eq!(
            (error.code, error.message.contains("audio.boost_above_100")),
            (ErrorCode::InvalidArgs, false),
            "{error}"
        );
    }

    #[test]
    fn boost_above_100_is_off_by_default_and_survives_a_save_and_load() {
        let dir = TempDir::new("au-boost-setting");
        let path = dir.path().join("config.toml");
        let read = |settings: &toolcrab_core::Settings| {
            settings
                .section::<AudioSettings>("audio")
                .map(|section| section.boost_above_100)
        };
        let mut settings = toolcrab_core::Settings::default();
        assert!(!read(&settings).unwrap(), "off without a section");
        settings.set_key("audio", "listen_mic", true);
        assert!(!read(&settings).unwrap(), "off when the key is missing");
        settings.set_key("audio", "boost_above_100", true);
        settings.save(&path).unwrap();
        let loaded = toolcrab_core::Settings::load(&path).unwrap();
        assert!(read(&loaded).unwrap());
        assert!(
            loaded.section::<AudioSettings>("audio").unwrap().listen_mic,
            "the other keys kept"
        );
        settings.set_key("audio", "boost_above_100", false);
        settings.save(&path).unwrap();
        assert!(!read(&toolcrab_core::Settings::load(&path).unwrap()).unwrap());
        settings.set_key("audio", "boost_above_100", 1);
        assert!(
            read(&settings).is_err(),
            "not a bool: the caller uses the default"
        );
        let spec = crate::settings()
            .into_iter()
            .find(|spec| spec.key == "boost_above_100")
            .unwrap();
        assert_eq!(spec.default, json!(false));
        assert!(matches!(spec.kind, Kind::Bool));
    }

    #[test]
    fn device_controls_are_closed_by_default_and_survive_a_save_and_load() {
        let dir = TempDir::new("au-controls-setting");
        let path = dir.path().join("config.toml");
        let read = |settings: &toolcrab_core::Settings| {
            settings
                .section::<AudioSettings>("audio")
                .map(|section| section.device_controls_open)
        };
        let mut settings = toolcrab_core::Settings::default();
        assert!(!read(&settings).unwrap(), "closed without a section");
        settings.set_key("audio", "listen_mic", true);
        assert!(!read(&settings).unwrap(), "closed when the key is missing");
        settings.set_key("audio", "device_controls_open", true);
        settings.save(&path).unwrap();
        let loaded = toolcrab_core::Settings::load(&path).unwrap();
        assert!(read(&loaded).unwrap());
        assert!(
            loaded.section::<AudioSettings>("audio").unwrap().listen_mic,
            "the other keys kept"
        );
        settings.set_key("audio", "device_controls_open", false);
        settings.save(&path).unwrap();
        let loaded = toolcrab_core::Settings::load(&path).unwrap();
        assert!(!read(&loaded).unwrap());
        assert!(
            loaded.section::<AudioSettings>("audio").unwrap().listen_mic,
            "closing keeps the listening choice"
        );
        settings.set_key("audio", "device_controls_open", "open");
        assert!(
            read(&settings).is_err(),
            "not a bool: the caller uses the default"
        );
        let spec = crate::settings()
            .into_iter()
            .find(|spec| spec.key == "device_controls_open")
            .unwrap();
        assert_eq!(spec.default, json!(false));
        assert!(matches!(spec.kind, Kind::Bool));
    }

    #[test]
    fn pending_save_is_written_when_the_feature_stops() {
        let mut setup = setup("au-ui-stop-save");
        started(&mut setup);
        setup.handle.set_volume("com.apple.Music", 70).unwrap();
        setup.registry.sync(&|_| false);
        assert_eq!(
            saved_file(&setup.dir).unwrap()["apps"]["com.apple.Music"]["volume"],
            json!(70)
        );
    }

    pub(crate) fn music(setup: &Setup) -> AudioApp {
        setup
            .handle
            .apps()
            .into_iter()
            .find(|app| app.name == "Music")
            .unwrap()
    }

    #[test]
    fn an_app_balance_alone_taps_it_at_full_volume_and_the_centre_removes_the_tap() {
        let mut setup = setup("au-app-balance");
        started(&mut setup);
        let set = run(
            &mut setup.registry,
            BALANCE,
            json!({ "app": "Music", "balance": -30 }),
        )
        .unwrap();
        assert_eq!(set["balance"], -30);
        assert_eq!(set["volume"], 100);
        assert_eq!(setup.source.tap_balances(), [(vec![200], 1.0, -0.3)]);
        run(
            &mut setup.registry,
            BALANCE,
            json!({ "app": "Music", "balance": 60 }),
        )
        .unwrap();
        assert_eq!(
            setup.source.tap_balances(),
            [(vec![200], 1.0, 0.6)],
            "the same tap, a new balance"
        );
        assert_eq!(setup.source.started().len(), 1);
        let centred = run(
            &mut setup.registry,
            BALANCE,
            json!({ "app": "Music", "balance": 4 }),
        )
        .unwrap();
        assert_eq!(centred["balance"], 0);
        wait_until("tap removed", || setup.source.taps().is_empty());
        assert_eq!(setup.handle.saved_count(), 0);
    }

    #[test]
    fn an_equalizer_preset_alone_taps_the_app_and_a_change_reaches_the_same_tap() {
        let mut setup = setup("au-app-eq");
        started(&mut setup);
        let set = |setup: &mut Setup, preset: Value| {
            run(
                &mut setup.registry,
                EQUALIZER,
                json!({ "app": "Music", "preset": preset }),
            )
        };
        let rock = set(&mut setup, json!("rock")).unwrap();
        assert_eq!(rock["equalizer"], "rock");
        assert_eq!(
            (rock["volume"].clone(), rock["balance"].clone()),
            (json!(100), json!(0))
        );
        assert_eq!(setup.source.tap_balances(), [(vec![200], 1.0, 0.0)]);
        let [(_, first, gains)] = setup.source.tap_equalizers()[..] else {
            panic!("one tap");
        };
        assert_eq!(gains, EqPreset::Rock.gains().into());
        set(&mut setup, json!("vocal")).unwrap();
        let [(_, second, gains)] = setup.source.tap_equalizers()[..] else {
            panic!("one tap");
        };
        assert_eq!(gains, EqPreset::Vocal.gains().into());
        assert!(second > first, "the generation moves");
        assert_eq!(setup.source.started().len(), 1, "not rebuilt");
        for bad in [json!("disco"), json!("Rock"), json!(3), json!(null)] {
            assert!(set(&mut setup, bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(
            music(&setup).equalizer,
            EqPreset::Vocal.into(),
            "refused: unchanged"
        );
        let unknown = set(&mut setup, json!("disco")).unwrap_err().message;
        for preset in EqPreset::ALL {
            assert!(unknown.contains(preset.id()), "{unknown}");
        }
        setup
            .handle
            .set_equalizer("com.apple.Music", EqPreset::BassBoost.into())
            .unwrap();
        assert_eq!(music(&setup).equalizer, EqPreset::BassBoost.into());
        assert_eq!(setup.handle.saved_count(), 0, "Reset all would leave it");
        let file = setup.dir.path().join("volumes.json");
        wait_until("saved", || {
            std::fs::read_to_string(&file).is_ok_and(|saved| saved.contains(r#""bass_boost""#))
        });
        assert_eq!(set(&mut setup, json!("flat")).unwrap()["equalizer"], "flat");
        wait_until("tap removed", || setup.source.taps().is_empty());
        assert_eq!(setup.handle.saved_count(), 0);
    }

    #[test]
    fn a_saved_preset_starts_its_tap_with_those_gains_and_volume_reset_keeps_it() {
        let dir = TempDir::new("au-app-eq-saved");
        std::fs::write(
            dir.path().join("volumes.json"),
            r#"{"version":1,"apps":{"com.apple.Music":{"volume":60,"muted":false,"equalizer":"jazz"}}}"#,
        )
        .unwrap();
        let source = FakeSource::default();
        let feature = AudioFeature {
            fake: Some((source.clone(), Arc::new(owners), dir.path().to_path_buf())),
            ..AudioFeature::default()
        };
        let handle = feature.audio_handle();
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        let mut setup = Setup {
            registry,
            source,
            handle,
            dir,
        };
        started(&mut setup);
        wait_until("tap", || setup.source.taps().len() == 1);
        assert_eq!(
            setup.source.0.lock().unwrap().started_equalizers,
            [EqPreset::Jazz.gains().into()],
            "given as the tap is made, before its first buffer"
        );
        assert_eq!(
            setup.source.tap_equalizers()[0].2,
            EqPreset::Jazz.gains().into()
        );
        setup.handle.reset_volume("com.apple.Music").unwrap();
        assert_eq!(setup.source.tap_balances(), [(vec![200], 1.0, 0.0)]);
        assert_eq!(
            music(&setup).equalizer,
            EqPreset::Jazz.into(),
            "the preset stays"
        );
        assert_eq!(
            setup.source.tap_equalizers()[0].2,
            EqPreset::Jazz.gains().into()
        );
        run(&mut setup.registry, RESET, json!({ "app": "Music" })).unwrap();
        wait_until("tap removed", || setup.source.taps().is_empty());
        assert_eq!(music(&setup).equalizer, EqPreset::Flat.into());
    }

    #[test]
    fn without_an_app_equalizer_a_preset_is_refused_and_nothing_is_stored() {
        let mut setup = boosted_music(
            "au-app-eq-absent",
            native_boost().with(
                toolcrab_platform::Capability::AppEqualizer,
                toolcrab_platform::Support::Absent,
            ),
        );
        started(&mut setup);
        assert!(!setup.handle.equalizer_offered());
        let refused = setup
            .handle
            .set_equalizer("com.apple.Music", EqPreset::Rock.into())
            .unwrap_err();
        assert_eq!(
            refused,
            toolcrab_platform::Unsupported("an equalizer for one app").to_string()
        );
        let command = run(
            &mut setup.registry,
            EQUALIZER,
            json!({ "app": "Music", "preset": "rock" }),
        )
        .unwrap_err();
        assert_eq!(command.code, ErrorCode::Unsupported);
        assert_eq!(
            command.message,
            format!(
                "command `{EQUALIZER}` is not available on this system: it needs the \
                 `app_equalizer` capability"
            )
        );
        assert_eq!(music(&setup).equalizer, EqPreset::Flat.into());
        let saved = std::fs::read_to_string(setup.dir.path().join("volumes.json")).unwrap();
        assert!(!saved.contains("equalizer"), "{saved}");
        assert!(
            setup
                .source
                .tap_equalizers()
                .iter()
                .all(|(_, _, gains)| gains.is_flat())
        );
    }

    #[test]
    fn band_edits_start_from_the_preset_reach_the_same_tap_and_the_last_is_saved() {
        let mut setup = setup("au-app-eq-band");
        started(&mut setup);
        let handle = setup.handle.clone();
        handle
            .set_equalizer("com.apple.Music", EqPreset::Rock.into())
            .unwrap();
        wait_until("tap", || setup.source.taps().len() == 1);
        let generation = || setup.source.tap_equalizers()[0].1;
        let before = generation();
        handle.set_equalizer_band("com.apple.Music", 5, 7).unwrap();
        let app = music(&setup);
        assert_eq!(app.equalizer, EqChoice::Custom);
        assert_eq!(
            app.equalizer_bands,
            [5, 4, 3, 1, -1, 7, 1, 3, 4, 5],
            "rock, band 5 moved"
        );
        assert_eq!(generation(), before + 1);
        let mut last = generation();
        for db in -12..=12 {
            handle.set_equalizer_band("com.apple.Music", 0, db).unwrap();
            assert_eq!(generation(), last + 1, "{db}");
            last = generation();
        }
        handle.set_equalizer_band("com.apple.Music", 0, 12).unwrap();
        assert_eq!(generation(), last, "the same value again");
        assert_eq!(setup.source.started().len(), 1, "never rebuilt");
        for (db, played) in [
            (-13, -12),
            (13, 12),
            (i64::MIN, -12),
            (i64::MAX, 12),
            (-12, -12),
        ] {
            handle.set_equalizer_band("com.apple.Music", 9, db).unwrap();
            assert_eq!(music(&setup).equalizer_bands[9], played, "{db}");
        }
        assert_eq!(
            setup.source.tap_equalizers()[0].2.bands[9].unwrap().db,
            -12.0,
            "the tap plays the curve"
        );
        let error = handle
            .set_equalizer_band("com.apple.Music", 10, 0)
            .unwrap_err();
        assert!(error.contains("0 to 9"), "{error}");
        assert_eq!(
            music(&setup).equalizer_bands,
            [12, 4, 3, 1, -1, 7, 1, 3, 4, -12]
        );
        wait_until("saved", || {
            saved_file(&setup.dir).is_some_and(|file| {
                file["apps"]["com.apple.Music"]["equalizer_custom"]
                    == json!([12, 4, 3, 1, -1, 7, 1, 3, 4, -12])
            })
        });
        assert_eq!(
            saved_file(&setup.dir).unwrap()["apps"]["com.apple.Music"]["equalizer"],
            "custom"
        );
        handle
            .set_equalizer("com.apple.Music", EqPreset::Jazz.into())
            .unwrap();
        assert_eq!(
            music(&setup).equalizer_bands,
            [3, 2, 1, 2, -1, -1, 0, 1, 2, 3]
        );
        handle
            .set_equalizer("com.apple.Music", EqChoice::Custom)
            .unwrap();
        assert_eq!(
            music(&setup).equalizer_bands,
            [12, 4, 3, 1, -1, 7, 1, 3, 4, -12]
        );
        handle.set_equalizer_band("com.apple.Music", 4, 2).unwrap();
        assert_eq!(
            music(&setup).equalizer_bands,
            [12, 4, 3, 1, 2, 7, 1, 3, 4, -12]
        );
        let error = handle
            .set_equalizer_bands("com.apple.Music", &[1; 9])
            .unwrap_err();
        assert!(error.contains("exactly 10"), "{error}");
        assert!(
            handle
                .set_equalizer_bands("com.apple.Music", &[1; 11])
                .is_err()
        );
        handle
            .set_equalizer_bands("com.apple.Music", &[0; 10])
            .unwrap();
        let app = music(&setup);
        assert_eq!(
            (app.equalizer, app.equalizer_bands),
            (EqChoice::Custom, [0; 10])
        );
        wait_until("flat custom: no tap", || setup.source.taps().is_empty());
        handle
            .set_equalizer_bands("com.apple.Music", &[-20, 20, 0, 0, 0, 0, 0, 0, 0, 1])
            .unwrap();
        assert_eq!(
            music(&setup).equalizer_bands,
            [-12, 12, 0, 0, 0, 0, 0, 0, 0, 1]
        );
        wait_until("a custom curve taps the app", || {
            setup.source.taps().len() == 1
        });
    }

    #[test]
    fn an_all_zero_curve_stays_custom_and_saves_no_curve() {
        let mut setup = setup("au-app-eq-zero");
        started(&mut setup);
        let handle = setup.handle.clone();
        let saved_music = |setup: &Setup| {
            saved_file(&setup.dir).map(|file| file["apps"]["com.apple.Music"].clone())
        };
        let curve = [-12, 0, 0, 0, 5, 0, 0, 0, 0, 12];
        handle
            .set_equalizer_bands("com.apple.Music", &curve)
            .unwrap();
        wait_until("the curve saved", || {
            saved_music(&setup).is_some_and(|app| app["equalizer_custom"] == json!(curve))
        });
        wait_until("a custom curve taps the app", || {
            setup.source.taps().len() == 1
        });
        handle
            .set_equalizer_bands("com.apple.Music", &[0; 10])
            .unwrap();
        let app = music(&setup);
        assert_eq!(
            (app.equalizer, app.equalizer_bands),
            (EqChoice::Custom, [0; 10])
        );
        wait_until("zeros saved as no curve", || {
            saved_music(&setup).is_some_and(|app| {
                app["equalizer"] == "custom" && app.get("equalizer_custom").is_none()
            })
        });
        wait_until("flat custom: no tap", || setup.source.taps().is_empty());
        handle
            .set_equalizer_bands("com.apple.Music", &curve)
            .unwrap();
        handle
            .set_equalizer("com.apple.Music", EqPreset::Jazz.into())
            .unwrap();
        handle
            .set_equalizer_bands("com.apple.Music", &[0; 10])
            .unwrap();
        let app = music(&setup);
        assert_eq!(
            (app.equalizer, app.equalizer_bands),
            (EqChoice::Custom, [0; 10])
        );
        handle
            .set_equalizer("com.apple.Music", EqPreset::Rock.into())
            .unwrap();
        handle
            .set_equalizer("com.apple.Music", EqChoice::Custom)
            .unwrap();
        assert_eq!(
            music(&setup).equalizer_bands,
            [0; 10],
            "the kept curve is gone"
        );
    }

    #[test]
    fn the_equalizer_command_takes_bands_only_with_custom() {
        let mut setup = setup("au-app-eq-bands");
        started(&mut setup);
        let set = |setup: &mut Setup, args: Value| {
            let mut args = args;
            args["app"] = json!("Music");
            run(&mut setup.registry, EQUALIZER, args)
        };
        let curve = json!([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        let refused = set(&mut setup, json!({ "preset": "rock", "bands": curve })).unwrap_err();
        assert!(refused.message.contains("only with"), "{}", refused.message);
        for neither in [json!({}), json!({ "bands": null })] {
            let error = set(&mut setup, neither.clone()).unwrap_err();
            assert!(
                error.message.contains("give"),
                "{neither}: {}",
                error.message
            );
        }
        for neither in [
            json!({ "preset": null }),
            json!({ "preset": null, "bands": null }),
        ] {
            let error = equalizer_change(&setup.handle.shared, &neither, true).err();
            assert_eq!(
                error.as_deref(),
                Some("give `preset`, `saved`, `bands` or `points`"),
                "{neither}"
            );
        }
        for bad in [
            json!([1, 2, 3]),
            json!([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            json!([0, 0, 0, 0, 0, 0, 0, 0, 0, 13]),
            json!([-13, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            json!([0, 0, 0, 0, 0, 0, 0, 0, 0, 1.5]),
            json!([0, 0, 0, 0, 0, 0, 0, 0, 0, "1"]),
            json!("1,2,3"),
            json!("a,b,c,d,e,f,g,h,i,j"),
            json!(5),
        ] {
            let error = set(&mut setup, json!({ "preset": "custom", "bands": bad })).unwrap_err();
            assert!(
                error.message.contains("10 whole numbers"),
                "{bad}: {}",
                error.message
            );
        }
        assert_eq!(music(&setup).equalizer, EqChoice::default(), "all refused");
        let rock = set(&mut setup, json!({ "preset": "rock", "bands": null })).unwrap();
        assert_eq!(rock["equalizer"], "rock");
        let done = set(&mut setup, json!({ "preset": "custom", "bands": curve })).unwrap();
        assert_eq!(done["equalizer"], "custom");
        assert_eq!(
            done["equalizer_bands"],
            json!([1, 2, 3, 4, 5, 6, 7, 8, 9, 10])
        );
        let alone = set(&mut setup, json!({ "bands": "-12, 0,0,0,0,0,0,0,0, 12" })).unwrap();
        assert_eq!(
            alone["equalizer_bands"],
            json!([-12, 0, 0, 0, 0, 0, 0, 0, 0, 12])
        );
        let preset = set(&mut setup, json!({ "preset": "bass_boost" })).unwrap();
        assert_eq!(preset["equalizer"], "bass_boost");
        assert_eq!(
            preset["equalizer_bands"],
            json!([6, 5, 4, 2, 0, 0, 0, 0, 0, 0])
        );
        let back = set(&mut setup, json!({ "preset": "custom" })).unwrap();
        assert_eq!(
            back["equalizer_bands"],
            json!([-12, 0, 0, 0, 0, 0, 0, 0, 0, 12]),
            "the kept curve"
        );
        let listed = run(&mut setup.registry, LIST, json!({})).unwrap();
        let row = listed
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row["bundle_id"] == "com.apple.Music")
            })
            .unwrap();
        assert_eq!(row["equalizer"], "custom");
        assert_eq!(
            row["equalizer_bands"],
            json!([-12, 0, 0, 0, 0, 0, 0, 0, 0, 12])
        );
        setup.handle.reset_volume("com.apple.Music").unwrap();
        assert_eq!(
            music(&setup).equalizer_bands,
            [-12, 0, 0, 0, 0, 0, 0, 0, 0, 12]
        );
        setup
            .handle
            .set_equalizer("com.apple.Music", EqPreset::Flat.into())
            .unwrap();
        run(&mut setup.registry, RESET, json!({ "app": "Music" })).unwrap();
        setup
            .handle
            .set_equalizer("com.apple.Music", EqChoice::Custom)
            .unwrap();
        assert_eq!(
            music(&setup).equalizer_bands,
            [0; 10],
            "the reset cleared the kept curve"
        );
    }

    #[test]
    fn the_equalizer_command_plays_points_and_keeps_them_beside_the_curve() {
        let mut setup = setup("au-app-eq-points");
        started(&mut setup);
        let set = |setup: &mut Setup, args: Value| {
            let mut args = args;
            args["app"] = json!("Music");
            run(&mut setup.registry, EQUALIZER, args)
        };
        let point = |hz: u16, db: f64, q: f64, kind: &str| json!({ "hz": hz, "db": db, "q": q, "kind": kind });
        let curve = json!([1, 0, 0, 0, 0, 0, 0, 0, 0, 2]);
        set(&mut setup, json!({ "bands": curve })).unwrap();
        let done = set(
            &mut setup,
            json!({ "points": [
                { "hz": 2500, "db": -4 },
                { "hz": 60.4, "db": 4.75, "q": 0.5, "kind": "low_shelf" },
            ] }),
        )
        .unwrap();
        let listed = json!([
            point(2500, -4.0, 1.0, "peak"),
            point(60, 5.0, 0.5, "low_shelf")
        ]);
        assert_eq!(done["equalizer"], "points");
        assert_eq!(done["equalizer_points"], listed, "in the order given");
        assert_eq!(
            done["equalizer_bands"],
            json!(vec![0; 10]),
            "no slider plays"
        );
        let [(_, _, played)] = setup.source.tap_equalizers()[..] else {
            panic!("one tap");
        };
        assert_eq!(played, music(&setup).equalizer_points.curve());
        assert_eq!(played.bands[0].unwrap().hz, 2500.0, "slot by slot");
        assert_eq!(played.bands.iter().flatten().count(), 2);
        assert_eq!(setup.source.started().len(), 1, "the custom curve's tap");
        let rows = run(&mut setup.registry, LIST, json!({})).unwrap();
        let row = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["bundle_id"] == "com.apple.Music")
            .unwrap();
        assert_eq!(row["equalizer_points"], listed);

        let custom = set(&mut setup, json!({ "preset": "custom" })).unwrap();
        assert_eq!(custom["equalizer_bands"], curve, "the curve was kept");
        assert_eq!(custom["equalizer_points"], json!([]), "they do not play");
        set(&mut setup, json!({ "preset": "custom", "bands": curve })).unwrap();
        setup.handle.reset_volume("com.apple.Music").unwrap();
        setup.handle.reset_volumes();
        let back = set(&mut setup, json!({ "preset": "points" })).unwrap();
        assert_eq!(back["equalizer_points"], listed, "the points were kept");

        let text = set(
            &mut setup,
            json!({ "preset": "points", "points": "100:3:1.0, 2500:-4:2.0" }),
        )
        .unwrap();
        assert_eq!(
            text["equalizer_points"],
            json!([point(100, 3.0, 1.0, "peak"), point(2500, -4.0, 2.0, "peak")])
        );
        for none in [json!([]), json!("")] {
            set(&mut setup, json!({ "points": "100:3" })).unwrap();
            let cleared = set(&mut setup, json!({ "points": none })).unwrap();
            assert_eq!(cleared["equalizer"], "points", "{none}");
            assert_eq!(cleared["equalizer_points"], json!([]), "{none}");
        }
        wait_until("no points: no tap", || setup.source.taps().is_empty());
    }

    #[test]
    fn the_equalizer_commands_refuse_points_out_of_range_too_many_or_with_another_preset() {
        let mut setup = setup("au-eq-points-refused");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        let ten = ["100:1"; 10].join(",");
        let list = |count: usize| Value::from(vec![json!({ "hz": 100, "db": 1 }); count]);
        for name in [EQUALIZER, MASTER_EQUALIZER] {
            let set = |setup: &mut Setup, mut args: Value| {
                if name == EQUALIZER {
                    args["app"] = json!("Music");
                }
                run(&mut setup.registry, name, args)
            };
            for (args, reason) in [
                (json!({ "points": list(11) }), "at most 10 points, got 11"),
                (
                    json!({ "points": format!("{ten},100:1") }),
                    "at most 10 points, got 11",
                ),
                (
                    json!({ "points": "100:1,19:1" }),
                    "point 2: `hz` must be 20 to 20000",
                ),
                (
                    json!({ "points": [{ "hz": 100, "db": 12.5 }] }),
                    "point 1: `db` must be -12 to 12",
                ),
                (
                    json!({ "points": "100:1:6.01" }),
                    "point 1: `q` must be 0.3 to 6",
                ),
                (json!({ "points": "NaN:1" }), "finite"),
                (
                    json!({ "points": "1e999:1" }),
                    "point 1: `hz` must be 20 to 20000",
                ),
                (
                    json!({ "points": [{ "hz": 100, "db": -1e39 }] }),
                    "point 1: `db` must be -12 to 12",
                ),
                (json!({ "points": "100" }), "hz:db[:q[:kind]]"),
                (json!({ "points": "100:1," }), "point 2"),
                (json!({ "points": 5 }), "must be a list"),
                (
                    json!({ "points": [{ "hz": 100, "db": 1, "Q": 2 }] }),
                    "unknown key `Q`",
                ),
                (
                    json!({ "points": [{ "hz": 100, "db": 1, "kind": "notch" }] }),
                    "peak, low_shelf, high_shelf",
                ),
                (
                    json!({ "points": "100:1", "bands": vec![0; 10] }),
                    "not both",
                ),
                (
                    json!({ "preset": "custom", "points": "100:1" }),
                    "only with",
                ),
                (json!({ "preset": "rock", "points": "100:1" }), "only with"),
                (
                    json!({ "preset": "points", "bands": vec![0; 10] }),
                    "only with",
                ),
            ] {
                let message = set(&mut setup, args.clone()).unwrap_err().message;
                assert!(message.contains(reason), "{name} {args}: {message}");
            }
            assert_eq!(music(&setup).equalizer, EqChoice::default(), "all refused");
            for ten in [list(10), json!(ten)] {
                set(&mut setup, json!({ "points": ten })).unwrap();
                let played = music(&setup).equalizer_points;
                assert_eq!(played.0.iter().flatten().count(), 10, "{name}");
            }
            set(&mut setup, json!({ "preset": "flat" })).unwrap();
            run(&mut setup.registry, RESET, json!({})).unwrap();
        }
        let refused = run(
            &mut setup.registry,
            EQUALIZER,
            json!({ "app": "Music", "preset": "default", "points": "100:1" }),
        );
        assert!(refused.is_err(), "following takes no points");
    }

    /// The setting of the app `key`, with what it keeps while something else plays.
    fn kept_setting(handle: &AudioHandle, key: &str) -> Setting {
        let mut kept = Setting::default();
        let read = |setting: &mut Setting| kept = *setting;
        handle.shared.update(key, read, Apply::Async).unwrap();
        kept
    }

    #[test]
    fn an_empty_list_of_points_alone_removes_them_and_leaves_what_plays() {
        let mut setup = setup("au-eq-points-cleared");
        started(&mut setup);
        setup.handle.set_master_equalizer_on(true);
        let handle = setup.handle.clone();
        for name in [EQUALIZER, MASTER_EQUALIZER] {
            let app = name == EQUALIZER;
            let mut set = |mut args: Value| {
                if app {
                    args["app"] = json!("Music");
                }
                run(&mut setup.registry, name, args).unwrap()
            };
            let choice_key = if app { "equalizer" } else { "master_equalizer" };
            let kept = || {
                if app {
                    kept_setting(&handle, "com.apple.Music").equalizer_points
                } else {
                    handle.master_equalizer().points
                }
            };
            let chosen: &[&str] = if app {
                &["rock", "custom", "flat", "points", "default"]
            } else {
                &["rock", "custom", "flat", "points"]
            };
            for none in [json!([]), json!(""), json!(" ")] {
                for &choice in chosen {
                    set(json!({ "points": "100:3" }));
                    set(json!({ "preset": choice }));
                    assert!(!kept().is_empty(), "{name} {choice}: kept");
                    let done = set(json!({ "points": none }));
                    assert_eq!(done[choice_key], choice, "{name} {none}");
                    assert!(kept().is_empty(), "{name} {none} under {choice}");
                }
                set(json!({ "points": "100:3" }));
                set(json!({ "preset": "rock" }));
                let done = set(json!({ "preset": "points", "points": none }));
                assert_eq!(done[choice_key], "points", "{name} {none}: named");
                assert!(kept().is_empty(), "{name} {none}: named");
            }
            set(json!({ "preset": "flat" }));
        }
    }

    #[test]
    fn a_volume_reset_keeps_the_curve_and_the_points_under_a_preset_both_ways() {
        let mut setup = setup("au-volume-reset-keeps");
        started(&mut setup);
        let handle = setup.handle.clone();
        let curve = [3, 0, 0, -2, 0, 0, 0, 0, 0, 6];
        let own = points(&[(100.0, 3.0), (200.0, -3.0)]);
        handle.set_equalizer_bands(MUSIC, &curve).unwrap();
        handle.set_equalizer_points(MUSIC, own).unwrap();
        handle.set_equalizer(MUSIC, EqPreset::Rock.into()).unwrap();
        for (all, balance) in [(false, 40), (true, 0)] {
            handle.set_balance(MUSIC, 40).unwrap();
            handle.set_volume(MUSIC, 50).unwrap();
            handle.set_muted(MUSIC, true).unwrap();
            if all {
                handle.reset_volumes();
            } else {
                handle.reset_volume(MUSIC).unwrap();
            }
            let expected = Setting {
                balance,
                equalizer: Some(EqPreset::Rock.into()),
                equalizer_custom: curve.map(|db| db as i8),
                equalizer_points: own,
                ..Setting::default()
            };
            assert_eq!(kept_setting(&handle, MUSIC), expected, "all: {all}");
        }
    }

    #[test]
    fn a_reset_removes_the_kept_points_of_the_app_or_of_all_and_the_master() {
        let mut setup = setup("au-eq-points-reset");
        started(&mut setup);
        setup.handle.set_master_equalizer_on(true);
        let handle = setup.handle.clone();
        let (own, master) = (points(&[(100.0, 3.0)]), points(&[(200.0, 3.0)]));
        let app_points = |key: &str| kept_setting(&handle, key).equalizer_points;
        let keep = || {
            for key in ["com.apple.Music", "com.example.Browser"] {
                handle.set_equalizer_points(key, own).unwrap();
                handle.set_equalizer(key, EqPreset::Rock.into()).unwrap();
            }
            handle.set_master_equalizer_points(master).unwrap();
            handle.set_master_equalizer(EqPreset::Rock.into()).unwrap();
        };
        keep();
        run(&mut setup.registry, RESET, json!({ "app": "Music" })).unwrap();
        assert!(app_points("com.apple.Music").is_empty());
        assert_eq!(app_points("com.example.Browser"), own, "only the app named");
        assert_eq!(handle.master_equalizer().points, master);
        keep();
        run(&mut setup.registry, RESET, json!({})).unwrap();
        assert!(app_points("com.apple.Music").is_empty());
        assert!(app_points("com.example.Browser").is_empty());
        assert_eq!(handle.master_equalizer(), EqSetting::default());
        wait_until("saved without points", || {
            saved_file(&setup.dir) == Some(json!({ "version": 1, "apps": {} }))
        });
    }

    #[test]
    fn a_command_whose_tap_fails_brings_back_the_points_kept_under_a_preset() {
        let mut setup = setup("au-eq-points-refused-tap");
        started(&mut setup);
        let handle = setup.handle.clone();
        let before = points(&[(100.0, 3.0), (200.0, -3.0)]);
        handle
            .set_equalizer_points("com.apple.Music", before)
            .unwrap();
        wait_until("tap", || handle.has_taps());
        handle
            .set_equalizer("com.apple.Music", EqPreset::Flat.into())
            .unwrap();
        wait_until("flat: no tap", || setup.source.taps().is_empty());
        drained(&setup);
        let args = json!({ "app": "Music", "points": "500:4" });
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        run(&mut setup.registry, EQUALIZER, args.clone()).unwrap_err();
        let setting = kept_setting(&handle, "com.apple.Music");
        assert_eq!(
            (setting.equalizer, setting.equalizer_points),
            (Some(EqPreset::Flat.into()), before)
        );
        wait_until("the points before in the file", || {
            saved_music_points(&setup) == Some(before)
        });
        setup.source.fail_taps(None);
        run(&mut setup.registry, EQUALIZER, args).unwrap();
        let setting = kept_setting(&handle, "com.apple.Music");
        assert_eq!(setting.equalizer_points, points(&[(500.0, 4.0)]));
    }

    #[test]
    fn points_too_high_for_the_outputs_rate_are_listed_as_left_out() {
        let mut setup = setup("au-eq-points-rate");
        started(&mut setup);
        let args =
            json!({ "app": "Music", "points": "19844:6,19845:6,20000:6:0.7:low_shelf,100:3" });
        run(&mut setup.registry, EQUALIZER, args.clone()).unwrap();
        let hz = |row: &Value, key: &str| {
            let points = row[key].as_array().unwrap().iter();
            points
                .map(|point| point["hz"].as_i64().unwrap())
                .collect::<Vec<_>>()
        };
        let all = vec![19_844, 19_845, 20_000, 100];
        let meter = setup.source.tap_meter_on(&[200]);
        for (rate, played, left_out) in [
            (0.0, all.clone(), vec![]),
            (44_100.0, vec![19_844, 100], vec![19_845, 20_000]),
            (48_000.0, all.clone(), vec![]),
            (96_000.0, all.clone(), vec![]),
        ] {
            meter.set_sample_rate(rate);
            let rows = run(&mut setup.registry, LIST, json!({})).unwrap();
            let mut rows = rows.as_array().unwrap().iter();
            let listed = rows.find(|row| row["name"] == "Music").unwrap();
            let done = run(&mut setup.registry, EQUALIZER, args.clone()).unwrap();
            for row in [listed, &done] {
                assert_eq!(hz(row, "equalizer_points"), played, "{rate}");
                assert_eq!(hz(row, "equalizer_points_left_out"), left_out, "{rate}");
            }
        }
        meter.set_sample_rate(44_100.0);
        let kept = music(&setup).equalizer_points;
        assert_eq!(
            kept.0.iter().flatten().count(),
            4,
            "all stay in the setting"
        );
    }

    #[test]
    fn following_apps_play_the_masters_points_and_keep_their_own() {
        let mut setup = setup("au-master-eq-points");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        run(
            &mut setup.registry,
            EQUALIZER,
            json!({ "app": "Music", "points": "80:2" }),
        )
        .unwrap();
        let own = music(&setup).equalizer_points;
        run(
            &mut setup.registry,
            EQUALIZER,
            json!({ "app": "Music", "preset": "default" }),
        )
        .unwrap();
        let set = run(
            &mut setup.registry,
            MASTER_EQUALIZER,
            json!({ "points": "100:3:1,2500:-4:2" }),
        )
        .unwrap();
        let points = json!([
            { "hz": 100, "db": 3.0, "q": 1.0, "kind": "peak" },
            { "hz": 2500, "db": -4.0, "q": 2.0, "kind": "peak" },
        ]);
        assert_eq!(
            set,
            json!({
                "master_equalizer": "points",
                "master_equalizer_saved": null,
                "master_equalizer_bands": vec![0; 10],
                "master_equalizer_points": points,
            })
        );
        let status = run(&mut setup.registry, STATUS, json!({})).unwrap();
        assert_eq!(status["master_equalizer_points"], points);
        let master = setup.handle.master_equalizer().curve();
        wait_until("every app plays them", || {
            let taps = setup.source.tap_equalizers();
            taps.len() == 3 && taps.iter().all(|(_, _, played)| *played == master)
        });
        let app = music(&setup);
        assert_eq!((app.equalizer, app.equalizer_own), (EqChoice::Points, None));
        assert_eq!(app.equalizer_points.to_json(), points);
        setup
            .handle
            .set_equalizer_band("com.apple.Music", 0, 6)
            .unwrap();
        assert_eq!(
            music(&setup).equalizer_bands,
            [6, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        setup
            .handle
            .set_equalizer("com.apple.Music", EqChoice::Points)
            .unwrap();
        assert_eq!(music(&setup).equalizer_points, own);
    }

    /// Points across the audible range, one per gain, the highest first so that sorting them
    /// would show.
    fn falling_points(count: usize) -> EqPoints {
        let values: Vec<_> = (0..count)
            .map(|index| (10_000.0 - 1_000.0 * index as f32, index as f32 - 4.5))
            .collect();
        points(&values)
    }

    /// The points stored in the file for `com.apple.Music`, read back.
    fn saved_music_points(setup: &Setup) -> Option<EqPoints> {
        let entry = saved_file(&setup.dir)?["apps"]["com.apple.Music"].clone();
        serde_json::from_value(entry.get("equalizer_points")?.clone()).ok()
    }

    fn saved_master_points(setup: &Setup) -> Option<EqPoints> {
        let file = saved_file(&setup.dir)?;
        serde_json::from_value(file.get("master_equalizer_points")?.clone()).ok()
    }

    #[test]
    fn dragged_points_reach_the_running_tap_at_once_and_only_the_last_is_saved() {
        let mut setup = setup("au-handle-points");
        started(&mut setup);
        let handle = setup.handle.clone();
        let set = |points| handle.set_equalizer_points("com.apple.Music", points);
        let heard = || setup.source.tap_equalizers()[0].2;
        let first = points(&[(100.0, 3.0)]);
        set(first).unwrap();
        // The service's own view of the tap: the fake records it a moment earlier.
        wait_until("tap", || handle.has_taps());
        assert_eq!(heard(), first.curve(), "1 point");
        wait_until("first save", || saved_music_points(&setup) == Some(first));

        let ten = falling_points(BANDS);
        set(ten).unwrap();
        assert_eq!(heard(), ten.curve(), "10 points, each in its slot");
        assert_eq!(music(&setup).equalizer_points, ten);

        let mut gap = ten;
        gap.0[3] = None;
        set(gap).unwrap();
        assert_eq!(heard(), gap.curve(), "a removed point leaves its slot");
        assert_eq!(heard().bands[3], None);
        assert_eq!(heard().bands[4], ten.curve().bands[4]);

        let mut last = gap;
        for step in 0..=24 {
            last.0[0] = points(&[(200.0, step as f32 / 2.0 - 6.0)]).0[0];
            set(last).unwrap();
            assert_eq!(heard(), last.curve(), "step {step}");
        }
        assert_eq!(
            saved_music_points(&setup),
            Some(first),
            "nothing written during the drag"
        );
        assert_eq!(setup.source.started().len(), 1, "never rebuilt");
        wait_until("the last points saved, the gap included", || {
            saved_music_points(&setup) == Some(last)
        });
        assert_eq!(
            saved_file(&setup.dir).unwrap()["apps"]["com.apple.Music"]["equalizer"],
            "points"
        );

        set(EqPoints::default()).unwrap();
        let app = music(&setup);
        assert_eq!(
            (app.equalizer_own, app.equalizer_points),
            (Some(EqChoice::Points), EqPoints::default()),
            "no points: flat, still the points' choice"
        );
        wait_until("no points: no tap", || setup.source.taps().is_empty());
    }

    #[test]
    fn dragged_master_points_reach_the_running_taps_at_once_and_only_the_last_is_saved() {
        let mut setup = setup("au-handle-master-points");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        let handle = setup.handle.clone();
        let first = falling_points(1);
        handle.set_master_equalizer_points(first).unwrap();
        wait_until("a tap for each app", || setup.source.taps().len() == 3);
        wait_until("first save", || saved_master_points(&setup) == Some(first));
        drained(&setup);
        let mut last = first;
        for count in 2..=BANDS {
            last = falling_points(count);
            handle.set_master_equalizer_points(last).unwrap();
            for (pids, _, heard) in setup.source.tap_equalizers() {
                assert_eq!(heard, last.curve(), "{count} points on {pids:?}");
            }
        }
        assert_eq!(
            saved_master_points(&setup),
            Some(first),
            "nothing written during the drag"
        );
        assert_eq!(setup.source.started().len(), 3, "never rebuilt");
        wait_until("the last points saved", || {
            saved_master_points(&setup) == Some(last)
        });
        let file = saved_file(&setup.dir).unwrap();
        assert_eq!(file["master_equalizer"], "points");
        handle
            .set_master_equalizer_points(EqPoints::default())
            .unwrap();
        let master = handle.master_equalizer();
        assert_eq!(
            (master.choice, master.playing_points()),
            (EqChoice::Points, EqPoints::default())
        );
        wait_until("no points: no taps", || setup.source.taps().is_empty());
    }

    #[test]
    fn points_set_right_before_the_feature_stops_are_saved() {
        let mut setup = setup("au-handle-points-stop");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        let (own, master) = (falling_points(2), falling_points(3));
        setup
            .handle
            .set_equalizer_points("com.apple.Music", own)
            .unwrap();
        setup.handle.set_master_equalizer_points(master).unwrap();
        setup.registry.sync(&|_| false);
        assert_eq!(saved_music_points(&setup), Some(own));
        assert_eq!(saved_master_points(&setup), Some(master));
    }

    #[test]
    fn an_apps_points_and_the_masters_do_not_touch_each_other_or_the_custom_curves() {
        let mut setup = setup("au-handle-points-apart");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        let handle = setup.handle.clone();
        let (own_curve, master_curve) = ([1; BANDS], [2; BANDS]);
        handle
            .set_equalizer_bands("com.apple.Music", &own_curve)
            .unwrap();
        handle.follow_master_equalizer("com.apple.Music").unwrap();
        handle.set_master_equalizer_bands(&master_curve).unwrap();

        let master = falling_points(3);
        handle.set_master_equalizer_points(master).unwrap();
        let read = handle.master_equalizer();
        assert_eq!(
            (read.choice, read.playing_points()),
            (EqChoice::Points, master)
        );
        assert_eq!(read.custom, [2; BANDS], "the master's curve is kept");
        let app = music(&setup);
        assert_eq!((app.equalizer_own, app.equalizer_points), (None, master));

        let own = falling_points(2);
        handle.set_equalizer_points("com.apple.Music", own).unwrap();
        assert_eq!(handle.master_equalizer(), read, "the master is untouched");
        let app = music(&setup);
        assert_eq!(
            (app.equalizer_own, app.equalizer_points),
            (Some(EqChoice::Points), own)
        );
        assert_eq!(browser(&setup).equalizer_points, master, "still follows");

        let moved = falling_points(4);
        handle.set_master_equalizer_points(moved).unwrap();
        assert_eq!(music(&setup).equalizer_points, own, "the app is untouched");
        wait_until("Music plays its points, the others the master's", || {
            let taps = setup.source.tap_equalizers();
            taps.len() == 3
                && taps.iter().all(|(pids, _, heard)| {
                    *heard == if *pids == [200] { own } else { moved }.curve()
                })
        });

        handle
            .set_equalizer("com.apple.Music", EqChoice::Custom)
            .unwrap();
        assert_eq!(
            music(&setup).equalizer_bands,
            [1; BANDS],
            "the app's curve is kept"
        );
    }

    #[test]
    fn points_whose_tap_fails_go_back_to_the_points_before() {
        let mut setup = setup("au-handle-points-fail");
        started(&mut setup);
        let before = points(&[(500.0, 0.0)]);
        setup
            .handle
            .set_equalizer_points("com.apple.Music", before)
            .unwrap();
        drained(&setup);
        assert!(setup.source.taps().is_empty());
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        setup
            .handle
            .set_equalizer_points("com.apple.Music", points(&[(500.0, 4.0)]))
            .unwrap();
        wait_until("failure shown", || music(&setup).tap_error.is_some());
        let app = music(&setup);
        assert_eq!(
            (app.equalizer_own, app.equalizer_points),
            (Some(EqChoice::Points), before)
        );
        assert_eq!(saved_music_points(&setup), Some(before));
    }

    const MUSIC: &str = "com.apple.Music";

    /// Re-plans the taps and waits for it; `drained` only waits.
    fn planned(setup: &Setup) {
        setup.handle.shared.planned().unwrap();
    }

    /// From now on no tap can start: there is no output device to play to.
    fn no_output(setup: &Setup) {
        plays_to(setup, &[], None);
        planned(setup);
        assert!(setup.source.taps().is_empty(), "no device: no tap");
    }

    /// The speakers are there (again) but every tap towards them is refused.
    fn refusing_speakers(setup: &Setup) {
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        plays_to(setup, &[], Some("speakers"));
        planned(setup);
    }

    /// Asks for `volume` for Music, whose tap must be refused.
    fn refused_volume(setup: &mut Setup, volume: u16) {
        let args = json!({ "app": "Music", "volume": volume });
        let error = run(&mut setup.registry, SET, args).unwrap_err();
        assert!(error.message.contains("refused"), "{}", error.message);
    }

    #[test]
    fn points_undone_before_their_tap_starts_stay_kept_when_a_later_tap_fails() {
        let mut setup = setup("au-undone-points");
        started(&mut setup);
        let handle = setup.handle.clone();
        let kept = points(&[(100.0, 3.0), (200.0, -3.0)]);
        no_output(&setup);
        handle.set_equalizer_points(MUSIC, kept).unwrap();
        handle.set_equalizer(MUSIC, EqPreset::Flat.into()).unwrap();
        refusing_speakers(&setup);
        assert!(setup.source.started().is_empty(), "flat needs no tap");
        let args = json!({ "app": "Music", "points": "500:4" });
        run(&mut setup.registry, EQUALIZER, args).unwrap_err();
        let app = music(&setup);
        assert_eq!(
            (app.equalizer_own, handle.kept_equalizer_points(MUSIC)),
            (Some(EqPreset::Flat.into()), kept)
        );
        assert_eq!(saved_music_points(&setup), Some(kept));
    }

    #[test]
    fn a_volume_undone_or_reset_before_its_tap_starts_leaves_nothing_to_restore() {
        type Undo = fn(&AudioHandle);
        let undos: [(&str, Undo); 3] = [
            ("100 %", |handle| handle.set_volume(MUSIC, 100).unwrap()),
            ("reset", |handle| handle.reset(Some(MUSIC)).unwrap()),
            ("reset volumes", |handle| handle.reset_volumes()),
        ];
        for (index, (what, undo)) in undos.into_iter().enumerate() {
            let mut setup = setup(&format!("au-undone-volume-{index}"));
            started(&mut setup);
            let handle = setup.handle.clone();
            handle.set_volume(MUSIC, 80).unwrap();
            wait_until("80 % plays", || setup.source.taps().len() == 1);
            no_output(&setup);
            handle.set_volume(MUSIC, 50).unwrap();
            undo(&handle);
            refusing_speakers(&setup);
            refused_volume(&mut setup, 30);
            assert_eq!(music(&setup).volume, 100, "{what}: not the 80 % before");
        }
    }

    #[test]
    fn changes_waiting_for_one_tap_all_go_back_to_the_setting_that_last_played() {
        let mut setup = setup("au-waiting-changes");
        started(&mut setup);
        let handle = setup.handle.clone();
        handle.set_volume(MUSIC, 80).unwrap();
        wait_until("80 % plays", || setup.source.taps().len() == 1);
        no_output(&setup);
        handle.set_volume(MUSIC, 50).unwrap();
        handle.set_volume(MUSIC, 30).unwrap();
        refusing_speakers(&setup);
        let app = music(&setup);
        assert_eq!(app.volume, 80, "neither the 50 % nor the 30 % played");
        assert!(app.tap_error.is_some());
    }

    #[test]
    fn a_change_that_played_is_what_a_later_failed_change_goes_back_to() {
        let mut setup = setup("au-played-change");
        started(&mut setup);
        setup.handle.set_volume(MUSIC, 50).unwrap();
        wait_until("50 % plays", || setup.source.taps().len() == 1);
        no_output(&setup);
        setup.handle.set_volume(MUSIC, 30).unwrap();
        refusing_speakers(&setup);
        assert_eq!(music(&setup).volume, 50, "not the 100 % before it");
        refused_volume(&mut setup, 20);
        assert_eq!(music(&setup).volume, 50, "the same after one more");
    }

    #[test]
    fn a_master_undone_before_its_taps_start_stays_undone_when_a_later_one_fails() {
        let mut setup = setup("au-undone-master");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        let handle = setup.handle.clone();
        let kept = points(&[(100.0, 3.0)]);
        no_output(&setup);
        handle.set_master_equalizer_points(kept).unwrap();
        handle.set_master_equalizer(EqPreset::Flat.into()).unwrap();
        refusing_speakers(&setup);
        let args = json!({ "points": "500:4" });
        run(&mut setup.registry, MASTER_EQUALIZER, args).unwrap_err();
        let master = handle.master_equalizer();
        assert_eq!(
            (master.choice, master.points),
            (EqPreset::Flat.into(), kept)
        );
        assert_eq!(saved_master_points(&setup), Some(kept));
    }

    /// Overlapping master commands with every tap start held until the test answers it.
    struct Overlap {
        /// Before `setup`: dropping that waits for a tap start still held.
        answers: std::sync::mpsc::Sender<Option<TapError>>,
        setup: Setup,
        /// The master before the commands: flat, with points of its own.
        before: EqSetting,
        entered: std::sync::mpsc::Receiver<Vec<u32>>,
    }

    type Outcome = std::thread::JoinHandle<Result<EqSetting, service::Refused>>;

    impl Overlap {
        /// Only `followers` follow the master; the others play their own flat.
        fn new(name: &str, followers: &[&str]) -> Self {
            let mut setup = setup(name);
            setup.handle.set_master_equalizer_on(true);
            started(&mut setup);
            let handle = setup.handle.clone();
            for app in [MUSIC, "com.example.Browser", "com.example.daemon"] {
                if !followers.contains(&app) {
                    handle.set_equalizer(app, EqPreset::Flat.into()).unwrap();
                }
            }
            handle
                .set_master_equalizer_points(points(&[(100.0, 3.0)]))
                .unwrap();
            handle.set_master_equalizer(EqPreset::Flat.into()).unwrap();
            planned(&setup);
            let (entered, answers) = gate_tap_starts(&setup);
            Self {
                before: handle.master_equalizer(),
                setup,
                entered,
                answers,
            }
        }

        /// Sets the master to `preset` on a thread of its own, which waits for the taps.
        fn command(&self, preset: EqPreset) -> Outcome {
            let shared = self.setup.handle.shared.clone();
            let command = std::thread::spawn(move || {
                shared
                    .set_master_equalizer(|master| master.with_choice(preset), service::Apply::Wait)
            });
            wait_until("the command's master", || self.plays(preset));
            command
        }

        fn plays(&self, preset: EqPreset) -> bool {
            self.setup.handle.master_equalizer() == self.before.with_choice(preset)
        }

        /// Waits until a tap on `pids` starts, and holds it there.
        fn held(&self, pids: &[u32]) {
            let limit = Duration::from_secs(10);
            assert_eq!(self.entered.recv_timeout(limit).unwrap(), pids);
        }

        fn start(&self) {
            self.answers.send(None).unwrap();
        }

        fn refuse(&self) {
            let refused = TapError::Refused {
                step: "create the tap",
                status: 1,
            };
            self.answers.send(Some(refused)).unwrap();
        }

        /// The master in the end: shown, and in the file.
        fn ends_at(self, master: EqSetting) {
            self.setup.source.0.lock().unwrap().tap_gate = None;
            drop(self.answers);
            planned(&self.setup);
            assert_eq!(self.setup.handle.master_equalizer(), master);
            let store = VolumeStore::new(self.setup.dir.path().to_path_buf());
            assert_eq!(store.load_all().unwrap().master_equalizer, master);
        }
    }

    #[test]
    fn a_refused_master_leaves_the_newer_one_which_goes_back_past_it_when_refused_too() {
        for (index, second_starts) in [false, true].into_iter().enumerate() {
            let overlap = Overlap::new(&format!("au-overlap-first-refused-{index}"), &[MUSIC]);
            let first = overlap.command(EqPreset::Rock);
            overlap.held(&[200]);
            let second = overlap.command(EqPreset::Pop);
            overlap.refuse();
            first.join().unwrap().unwrap_err();
            assert!(overlap.plays(EqPreset::Pop), "the second one still waits");
            overlap.held(&[200]);
            let before = overlap.before;
            if second_starts {
                overlap.start();
                let pop = second.join().unwrap().unwrap();
                assert_eq!(pop, before.with_choice(EqPreset::Pop));
                overlap.ends_at(pop);
            } else {
                overlap.refuse();
                second.join().unwrap().unwrap_err();
                overlap.ends_at(before);
            }
        }
    }

    #[test]
    fn a_refused_master_goes_back_to_an_older_one_that_was_accepted_meanwhile() {
        let overlap = Overlap::new("au-overlap-second-refused", &[MUSIC]);
        let first = overlap.command(EqPreset::Rock);
        overlap.held(&[200]);
        overlap.setup.source.emit(scene(), Some("headphones"));
        let second = overlap.command(EqPreset::Pop);
        overlap.start();
        let rock = first.join().unwrap().unwrap();
        overlap.held(&[200]);
        overlap.refuse();
        overlap.held(&[200]);
        overlap.refuse();
        second.join().unwrap().unwrap_err();
        overlap.ends_at(rock);
    }

    #[test]
    fn a_refused_master_never_undoes_a_newer_change_that_waits_for_nothing() {
        type Newer = fn(&AudioHandle);
        let ways: [(&str, Newer); 2] = [
            ("the mixer", |handle| {
                handle.set_master_equalizer(EqPreset::Vocal.into()).unwrap()
            }),
            ("reset", |handle| handle.reset(None).unwrap()),
        ];
        for (index, (what, newer)) in ways.into_iter().enumerate() {
            let overlap = Overlap::new(&format!("au-overlap-at-once-{index}"), &[MUSIC]);
            let first = overlap.command(EqPreset::Rock);
            overlap.held(&[200]);
            newer(&overlap.setup.handle);
            let master = overlap.setup.handle.master_equalizer();
            overlap.refuse();
            first.join().unwrap().unwrap_err();
            assert_eq!(overlap.setup.handle.master_equalizer(), master, "{what}");
        }
    }

    #[test]
    fn a_master_is_refused_also_when_a_newer_command_cleared_its_error_before_the_answer() {
        let overlap = Overlap::new("au-overlap-cleared-error", &[MUSIC, "com.example.daemon"]);
        let first = overlap.command(EqPreset::Rock);
        overlap.held(&[200]);
        overlap.refuse();
        overlap.held(&[600]);
        assert!(music(&overlap.setup).tap_error.is_some());
        let second = overlap.command(EqPreset::Pop);
        wait_until("the error cleared", || {
            music(&overlap.setup).tap_error.is_none()
        });
        overlap.start();
        first.join().unwrap().unwrap_err();
        overlap.held(&[200]);
        overlap.refuse();
        second.join().unwrap().unwrap_err();
        let before = overlap.before;
        overlap.ends_at(before);
    }

    #[test]
    fn an_app_that_follows_a_master_gone_flat_still_follows_when_a_later_tap_fails() {
        type Quiet = fn(&AudioHandle);
        let ways: [(&str, Quiet); 2] = [
            ("off", |handle| handle.set_master_equalizer_on(false)),
            ("flat", |handle| {
                handle.set_master_equalizer(EqPreset::Flat.into()).unwrap()
            }),
        ];
        for (index, (what, quiet)) in ways.into_iter().enumerate() {
            let mut setup = setup(&format!("au-follows-gone-master-{index}"));
            setup.handle.set_master_equalizer_on(true);
            started(&mut setup);
            let handle = setup.handle.clone();
            no_output(&setup);
            handle.set_equalizer(MUSIC, EqPreset::Flat.into()).unwrap();
            handle.set_master_equalizer(EqPreset::Rock.into()).unwrap();
            handle.follow_master_equalizer(MUSIC).unwrap();
            quiet(&handle);
            refusing_speakers(&setup);
            refused_volume(&mut setup, 50);
            let app = music(&setup);
            assert_eq!((app.volume, app.equalizer_own), (100, None), "{what}");
        }
    }

    #[test]
    fn an_app_the_master_leaves_out_still_follows_it_when_a_later_tap_fails() {
        let mut setup = setup("au-left-out-follows");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        let handle = setup.handle.clone();
        handle.set_equalizer(MUSIC, EqPreset::Flat.into()).unwrap();
        plays_to(&setup, &[(200, "hdmi")], Some("speakers"));
        handle.set_master_equalizer(EqPreset::Rock.into()).unwrap();
        handle.follow_master_equalizer(MUSIC).unwrap();
        planned(&setup);
        assert!(music(&setup).master_left_out);
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        refused_volume(&mut setup, 50);
        let app = music(&setup);
        assert_eq!((app.volume, app.equalizer_own), (100, None));
    }

    #[test]
    fn an_app_whose_master_tap_waited_for_a_device_goes_back_to_its_own_flat_when_refused() {
        let mut setup = setup("au-waits-for-device");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        let handle = setup.handle.clone();
        handle.set_equalizer(MUSIC, EqPreset::Flat.into()).unwrap();
        no_output(&setup);
        handle.set_master_equalizer(EqPreset::Rock.into()).unwrap();
        handle.follow_master_equalizer(MUSIC).unwrap();
        planned(&setup);
        refusing_speakers(&setup);
        let app = music(&setup);
        assert!(app.tap_error.is_some());
        assert_eq!(app.equalizer_own, Some(EqPreset::Flat.into()));
    }

    #[test]
    fn a_boost_switched_off_before_its_tap_starts_stays_saved_when_a_later_tap_fails() {
        let mut setup = saved_setup(
            "au-undone-boost",
            r#"{"version":1,"apps":{}}"#,
            toolcrab_platform::Capabilities::ALL,
        );
        started(&mut setup);
        let handle = setup.handle.clone();
        handle.set_boost_allowed(true);
        no_output(&setup);
        handle.set_volume(MUSIC, 150).unwrap();
        handle.set_boost_allowed(false);
        refusing_speakers(&setup);
        assert!(setup.source.started().is_empty(), "100 % needs no tap");
        handle.set_boost_allowed(true);
        wait_until("refused", || music(&setup).tap_error.is_some());
        assert_eq!(music(&setup).volume, 150);
    }

    #[test]
    fn points_for_an_unknown_app_are_refused_as_a_band_is() {
        let mut setup = setup("au-handle-points-unknown");
        started(&mut setup);
        let handle = &setup.handle;
        let refused = handle
            .set_equalizer_points("com.example.Nobody", falling_points(1))
            .unwrap_err();
        assert_eq!(
            refused,
            handle
                .set_equalizer_band("com.example.Nobody", 0, 1)
                .unwrap_err()
        );
        assert!(refused.contains("com.example.Nobody"), "{refused}");
        setup.registry.sync(&|_| false);
        assert_eq!(saved_file(&setup.dir), None, "nothing was stored");
    }

    #[test]
    fn a_saved_points_choice_without_points_plays_flat() {
        let mut setup = saved_setup(
            "au-eq-points-none",
            r#"{"version":1,"apps":{"com.apple.Music":{"volume":50,"muted":false,"equalizer":"points"}},"master_equalizer":"points"}"#,
            native_boost(),
        );
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        wait_until("the volume's tap", || setup.source.taps().len() == 1);
        assert_eq!(music(&setup).equalizer_own, Some(EqChoice::Points));
        assert_eq!(
            setup.source.0.lock().unwrap().started_equalizers,
            [toolcrab_platform::equalizer::EqCurve::flat()],
            "a flat master taps no other app"
        );
    }

    #[test]
    fn without_an_app_equalizer_a_stored_one_starts_no_tap_and_stays_in_the_file() {
        let mut setup = saved_music(
            "au-app-eq-elsewhere",
            r#"{"volume":100,"muted":false,"equalizer":"custom","equalizer_custom":[3,0,0,0,0,0,0,0,0,0]}"#,
            native_boost().with(
                toolcrab_platform::Capability::AppEqualizer,
                toolcrab_platform::Support::Absent,
            ),
        );
        started(&mut setup);
        assert!(
            setup.source.taps().is_empty(),
            "no tap for the equalizer alone"
        );
        let app = music(&setup);
        assert_eq!(
            (app.equalizer, app.equalizer_bands),
            (EqChoice::default(), [0; 10])
        );
        for refused in [
            setup.handle.set_equalizer_band("com.apple.Music", 0, 3),
            setup
                .handle
                .set_equalizer_bands("com.apple.Music", &[0; 10]),
            setup
                .handle
                .set_equalizer("com.apple.Music", EqChoice::Custom),
            setup
                .handle
                .set_equalizer_points("com.apple.Music", falling_points(1)),
        ] {
            assert_eq!(
                refused.unwrap_err(),
                toolcrab_platform::Unsupported("an equalizer for one app").to_string()
            );
        }
        setup.handle.set_balance("com.apple.Music", 50).unwrap();
        wait_until("balance tap", || setup.source.taps().len() == 1);
        assert!(
            setup.source.tap_equalizers()[0].2.is_flat(),
            "the tap plays flat"
        );
        wait_until("saved", || {
            saved_file(&setup.dir)
                .is_some_and(|file| file["apps"]["com.apple.Music"]["balance"] == 50)
        });
        let saved = &saved_file(&setup.dir).unwrap()["apps"]["com.apple.Music"];
        assert_eq!(
            saved["equalizer"], "custom",
            "kept for the system it came from"
        );
        assert_eq!(
            saved["equalizer_custom"],
            json!([3, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        );
        setup.handle.set_balance("com.apple.Music", 0).unwrap();
        wait_until("tap removed", || setup.source.taps().is_empty());
    }

    /// Each live tap's pids with whether it plays `gains`.
    fn taps_playing(
        setup: &Setup,
        gains: toolcrab_platform::equalizer::EqGains,
    ) -> Vec<(Vec<u32>, bool)> {
        let taps = setup.source.tap_equalizers();
        taps.into_iter()
            .map(|(pids, _, played)| (pids, played == gains.into()))
            .collect()
    }

    fn browser(setup: &Setup) -> AudioApp {
        let apps = setup.handle.apps();
        apps.into_iter().find(|app| app.name == "Browser").unwrap()
    }

    fn rounded(preset: EqPreset) -> [i8; BANDS] {
        EqSetting::default().with_choice(preset).bands()
    }

    #[test]
    fn an_equalizer_keeps_the_system_mixers_volume_until_the_app_has_its_own() {
        let mut setup = setup("au-eq-relative");
        started(&mut setup);
        set_volume(&mut setup, "Music", 50);
        setup.handle.set_master_equalizer_on(true);
        setup
            .handle
            .set_master_equalizer(EqPreset::Rock.into())
            .unwrap();
        wait_until("every controlled process tapped", || {
            setup.source.taps().len() == 3
        });
        assert_eq!(setup.source.relative_on(BROWSER), Some(true));
        assert_eq!(gain_on(&setup, BROWSER), Some(1.0));
        assert_eq!(
            setup.source.relative_on(&[200]),
            Some(false),
            "50 % is Toolcrab's volume"
        );
        let mut relative = setup.source.0.lock().unwrap().started_relative.clone();
        relative.sort();
        assert_eq!(
            relative,
            [BROWSER.to_vec(), vec![600]],
            "from the start, so no moment at 100 %"
        );

        for (volume, keeps) in [(99, false), (100, true)] {
            set_volume(&mut setup, "Browser", volume);
            assert_eq!(
                setup.source.relative_on(BROWSER),
                Some(keeps),
                "at {volume} %"
            );
        }
        setup
            .handle
            .set_equalizer("com.example.Browser", EqPreset::Jazz.into())
            .unwrap();
        assert_eq!(
            setup.source.relative_on(BROWSER),
            Some(true),
            "its own curve"
        );
        setup.handle.set_muted("com.example.Browser", true).unwrap();
        assert_eq!(setup.source.relative_on(BROWSER), Some(false), "muted");
    }

    #[test]
    fn a_starved_equalizer_tap_that_cannot_be_rebuilt_shows_its_error() {
        let mut setup = setup("au-eq-starved");
        started(&mut setup);
        setup
            .handle
            .set_equalizer("com.apple.Music", EqPreset::Rock.into())
            .unwrap();
        wait_until("a tap", || setup.source.taps().len() == 1);
        assert_eq!(setup.source.relative_on(&[200]), Some(true));
        let meter = setup.source.tap_meter(&[200]);
        setup.source.0.lock().unwrap().fail_with = Some(TapError::NoOutputDevice);
        starve(&meter);
        wait_until("the error", || {
            app_named(&setup, "com.apple.Music").tap_error.is_some()
        });
        assert_eq!(
            setup.source.started_at(&[200]).len(),
            2,
            "at the first failure, not after a quiet retry"
        );
    }

    /// Waits for the save of a change made before: it gives a notice of its own.
    fn saved_and_quiet(setup: &Setup) {
        wait_until("saved", || saved_file(&setup.dir).is_some());
        drained(setup);
    }

    /// Reads `shown` of the app called `name` at each notice from now on.
    fn read_at_each_notice<T: Send + 'static>(
        setup: &Setup,
        name: &'static str,
        shown: impl Fn(AudioApp) -> T + Send + Sync + 'static,
    ) -> std::sync::mpsc::Receiver<T> {
        let (seen, notices) = std::sync::mpsc::channel();
        let shared = setup.handle.shared.clone();
        setup.handle.on_change(move || {
            if let Some(app) = shared.apps().into_iter().find(|app| app.name == name) {
                let _ = seen.send(shown(app));
            }
        });
        notices
    }

    #[test]
    fn a_starved_tap_whose_rebuild_is_refused_shows_its_error_with_one_notice() {
        let mut setup = setup("au-starved-refused");
        started(&mut setup);
        setup.handle.set_volume(MUSIC, 30).unwrap();
        saved_and_quiet(&setup);
        let refused = TapError::Refused {
            step: "create the tap",
            status: 1,
        };
        let notices = read_at_each_notice(&setup, "Music", |app| app.tap_error);

        setup.source.fail_taps(Some(refused.clone()));
        starve(&setup.source.tap_meter(&[200]));
        let shown = notices.recv_timeout(Duration::from_secs(5));
        assert_eq!(shown, Ok(Some(refused)));
        drained(&setup);
        assert!(notices.try_recv().is_err(), "one notice");
        assert!(setup.source.taps().is_empty());
        assert_eq!(setup.source.started_at(&[200]).len(), 2);
    }

    #[test]
    fn a_starved_tap_rebuilt_with_nothing_to_show_gives_no_notice() {
        let mut setup = setup("au-starved-quiet");
        started(&mut setup);
        setup.handle.set_volume(MUSIC, 30).unwrap();
        saved_and_quiet(&setup);
        let old = setup.source.tap_meter(&[200]);
        let notices = read_at_each_notice(&setup, "Music", |_| ());

        old.record(0.5, 0.5, Instant::now());
        starve(&old);
        wait_until("rebuilt", || setup.source.started_at(&[200]).len() == 2);
        drained(&setup);
        assert!(!Arc::ptr_eq(&old, &setup.source.tap_meter(&[200])));
        assert!(notices.try_recv().is_err());
    }

    #[test]
    fn a_starved_tap_whose_rebuild_clears_its_problem_gives_one_notice() {
        let mut setup = setup("au-starved-cleared");
        started(&mut setup);
        let rock = EqPreset::Rock.into();
        setup.handle.set_equalizer(MUSIC, rock).unwrap();
        saved_and_quiet(&setup);
        let old = setup.source.tap_meter(&[200]);
        old.set_boost_problem(Some(toolcrab_platform::BoostProblem::Helper));
        assert!(music(&setup).reason.is_some());
        let notices = read_at_each_notice(&setup, "Music", |app| app.reason);

        starve(&old);
        let shown = notices.recv_timeout(Duration::from_secs(5));
        assert_eq!(shown, Ok(None), "it plays again");
        drained(&setup);
        assert!(notices.try_recv().is_err(), "one notice");
    }

    #[test]
    fn a_starved_duck_tap_that_is_gone_gives_a_notice_before_its_retry() {
        let (setup, ducking) = ducked_at_once("au-starved-duck-notice");
        ducking.set(Some(0.2));
        wait_until("lowered", || gain_on(&setup, BROWSER) == Some(0.04));
        let source = setup.source.clone();
        let notices = read_at_each_notice(&setup, "Browser", move |app| {
            (app.audible.is_some(), source.started_at(BROWSER).len())
        });

        setup.source.fail_taps(Some(TapError::NoOutputDevice));
        starve(&setup.source.tap_meter(BROWSER));
        let limit = Instant::now() + Duration::from_secs(5);
        let starts = loop {
            let left = limit.saturating_duration_since(Instant::now());
            let (tapped, starts) = notices
                .recv_timeout(left)
                .expect("a notice without the tap");
            if !tapped {
                break starts;
            }
        };
        assert_eq!(
            starts, 2,
            "at the failed rebuild, not at the retry after it"
        );
    }

    #[test]
    fn a_master_equalizer_taps_every_following_app_and_a_change_reaches_the_same_taps() {
        let mut setup = setup("au-master-eq");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        assert!(
            setup.source.taps().is_empty(),
            "flat: the sound plays directly"
        );
        let master =
            |setup: &mut Setup, args: Value| run(&mut setup.registry, MASTER_EQUALIZER, args);
        let rock = master(&mut setup, json!({ "preset": "rock" })).unwrap();
        assert_eq!(
            rock,
            json!({
                "master_equalizer": "rock",
                "master_equalizer_saved": null,
                "master_equalizer_bands": rounded(EqPreset::Rock),
                "master_equalizer_points": [],
            })
        );
        wait_until("every controlled process tapped", || {
            setup.source.taps().len() == 3
        });
        let mut tapped = taps_playing(&setup, EqPreset::Rock.gains());
        tapped.sort();
        assert_eq!(
            tapped,
            [(vec![101, 102], true), (vec![200], true), (vec![600], true)],
            "apps with no setting at all follow, the daemon too; the call app is never tapped"
        );
        let saved = saved_file(&setup.dir).unwrap();
        assert_eq!(saved["master_equalizer"], "rock");
        assert_eq!(saved["apps"], json!({}), "nothing stored per app");
        assert_eq!(setup.handle.saved_count(), 0);
        let list = run(&mut setup.registry, LIST, json!({})).unwrap();
        let row = |name: &str| {
            list.as_array()
                .unwrap()
                .iter()
                .find(|app| app["name"] == name)
                .unwrap()
                .clone()
        };
        assert_eq!(row("Music")["equalizer"], "default");
        assert_eq!(
            row("Music")["equalizer_bands"],
            json!(rounded(EqPreset::Rock))
        );
        let zoom = list
            .as_array()
            .unwrap()
            .iter()
            .find(|app| app["bundle_id"] == "us.zoom.xos")
            .unwrap();
        assert_eq!(
            (&zoom["equalizer"], &zoom["equalizer_bands"]),
            (&json!("flat"), &json!(vec![0; 10])),
            "a denied call app plays untouched"
        );
        let status = run(&mut setup.registry, STATUS, json!({})).unwrap();
        assert_eq!(status["master_equalizer"], "rock");
        let app = music(&setup);
        assert_eq!(
            (app.equalizer, app.equalizer_own, app.equalizer_bands),
            (EqPreset::Rock.into(), None, rounded(EqPreset::Rock))
        );

        setup
            .handle
            .set_master_equalizer(EqPreset::Vocal.into())
            .unwrap();
        wait_until("the new curve", || {
            taps_playing(&setup, EqPreset::Vocal.gains())
                .iter()
                .all(|(_, vocal)| *vocal)
        });
        assert_eq!(
            setup.source.started().len(),
            3,
            "the same taps, not rebuilt"
        );

        let own_flat = run(
            &mut setup.registry,
            EQUALIZER,
            json!({ "app": "Music", "preset": "flat" }),
        )
        .unwrap();
        assert_eq!(own_flat["equalizer"], "flat");
        assert_eq!(
            own_flat["equalizer_bands"],
            json!([0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        );
        wait_until("Music's tap removed", || setup.source.taps().len() == 2);
        assert!(
            taps_playing(&setup, EqPreset::Vocal.gains())
                .iter()
                .all(|(pids, vocal)| *vocal && *pids != [200]),
            "the others still follow"
        );
        assert_eq!(music(&setup).equalizer_own, Some(EqPreset::Flat.into()));

        master(&mut setup, json!({ "preset": "flat" })).unwrap();
        wait_until("every tap removed", || setup.source.taps().is_empty());
        assert!(
            saved_file(&setup.dir)
                .unwrap()
                .get("master_equalizer")
                .is_none()
        );
        let follow = run(
            &mut setup.registry,
            EQUALIZER,
            json!({ "app": "Music", "preset": "default" }),
        )
        .unwrap();
        assert_eq!(follow["equalizer"], "default");
        assert_eq!(music(&setup).equalizer_own, None);
        assert!(
            saved_file(&setup.dir).unwrap()["apps"]
                .get("com.apple.Music")
                .is_none(),
            "following again leaves nothing to remember"
        );
        setup
            .handle
            .set_master_equalizer(EqPreset::Pop.into())
            .unwrap();
        wait_until("Music follows again", || setup.source.taps().len() == 3);
    }

    #[test]
    fn a_band_moved_while_following_or_on_the_master_starts_from_the_curve_that_plays() {
        let mut setup = setup("au-master-eq-band");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        let handle = setup.handle.clone();
        let curve = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        handle.set_master_equalizer_bands(&curve).unwrap();
        handle.set_master_equalizer(EqPreset::Jazz.into()).unwrap();
        let master = handle.master_equalizer();
        assert_eq!(master.choice, EqPreset::Jazz.into());
        assert_eq!(
            master.custom,
            curve.map(|db| db as i8),
            "kept under the preset"
        );
        assert_eq!(master.bands(), rounded(EqPreset::Jazz));

        handle.set_equalizer_band("com.apple.Music", 0, -5).unwrap();
        let mut moved = rounded(EqPreset::Jazz);
        moved[0] = -5;
        let app = music(&setup);
        assert_eq!(
            (app.equalizer_own, app.equalizer_bands),
            (Some(EqChoice::Custom), moved),
            "the master's preset copied, then one band moved"
        );
        assert_eq!(
            browser(&setup).equalizer_own,
            None,
            "the other app still follows"
        );

        handle.set_master_equalizer_band(9, 7).unwrap();
        let mut master_moved = rounded(EqPreset::Jazz);
        master_moved[9] = 7;
        let master = handle.master_equalizer();
        assert_eq!(
            (master.choice, master.custom),
            (EqChoice::Custom, master_moved)
        );
        assert_eq!(browser(&setup).equalizer_bands, master_moved);
        assert_eq!(
            music(&setup).equalizer_bands,
            moved,
            "an own curve is not stacked"
        );
        let own = toolcrab_platform::equalizer::EqGains(moved.map(f32::from)).into();
        let master_gains =
            toolcrab_platform::equalizer::EqGains(master_moved.map(f32::from)).into();
        wait_until("Music plays its own curve, the others the master's", || {
            let taps = setup.source.tap_equalizers();
            taps.len() == 3
                && taps.iter().all(|(pids, _, gains)| {
                    *gains == if *pids == [200] { own } else { master_gains }
                })
        });

        assert!(handle.set_master_equalizer_band(10, 0).is_err());
        assert!(handle.set_master_equalizer_bands(&[1; 9]).is_err());
        assert!(handle.set_master_equalizer_bands(&[1; 11]).is_err());
        assert_eq!(
            handle.master_equalizer().custom,
            master_moved,
            "refused: unchanged"
        );
        handle
            .set_master_equalizer_bands(&[-20, 20, 0, 0, 0, 0, 0, 0, 0, i64::MAX])
            .unwrap();
        assert_eq!(
            handle.master_equalizer().bands(),
            [-12, 12, 0, 0, 0, 0, 0, 0, 0, 12],
            "the handle clamps"
        );
        let master =
            |setup: &mut Setup, args: Value| run(&mut setup.registry, MASTER_EQUALIZER, args);
        for refused in [
            json!({}),
            json!({ "preset": "default" }),
            json!({ "preset": "rock", "bands": curve }),
            json!({ "bands": [13, 0, 0, 0, 0, 0, 0, 0, 0, 0] }),
            json!({ "bands": [0, 0, 0] }),
        ] {
            assert!(master(&mut setup, refused.clone()).is_err(), "{refused}");
        }
        assert_eq!(
            handle.master_equalizer().bands(),
            [-12, 12, 0, 0, 0, 0, 0, 0, 0, 12]
        );
        let set = master(&mut setup, json!({ "bands": "0,0,0,0,0,0,0,0,0,-12" })).unwrap();
        assert_eq!(set["master_equalizer"], "custom");
        assert_eq!(
            set["master_equalizer_bands"],
            json!([0, 0, 0, 0, 0, 0, 0, 0, 0, -12])
        );
        let refused = run(
            &mut setup.registry,
            EQUALIZER,
            json!({ "app": "Music", "preset": "default", "bands": curve }),
        );
        assert!(refused.is_err(), "following takes no bands");
    }

    #[test]
    fn reset_all_volumes_keeps_the_master_and_audio_reset_drops_it_only_for_all() {
        let mut setup = setup("au-master-eq-reset");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        let handle = setup.handle.clone();
        handle.set_master_equalizer(EqPreset::Rock.into()).unwrap();
        handle.set_volume("com.apple.Music", 50).unwrap();
        handle
            .set_equalizer("com.apple.Music", EqPreset::Jazz.into())
            .unwrap();
        assert_eq!(handle.saved_count(), 1);
        handle.reset_volumes();
        let app = music(&setup);
        assert_eq!(
            (app.volume, app.equalizer_own),
            (100, Some(EqPreset::Jazz.into()))
        );
        assert_eq!(
            handle.master_equalizer().choice,
            EqPreset::Rock.into(),
            "Reset all keeps it"
        );

        run(&mut setup.registry, RESET, json!({ "app": "Music" })).unwrap();
        let app = music(&setup);
        assert_eq!(
            (app.equalizer_own, app.equalizer_bands),
            (None, rounded(EqPreset::Rock)),
            "one app follows again"
        );
        assert_eq!(handle.master_equalizer().choice, EqPreset::Rock.into());
        wait_until("all follow", || {
            let taps = taps_playing(&setup, EqPreset::Rock.gains());
            taps.len() == 3 && taps.iter().all(|(_, rock)| *rock)
        });

        handle.set_balance("com.apple.Music", 40).unwrap();
        run(&mut setup.registry, RESET, json!({})).unwrap();
        assert_eq!(
            handle.master_equalizer(),
            EqSetting::default(),
            "all: the master goes flat"
        );
        wait_until("every tap removed", || setup.source.taps().is_empty());
        let saved = saved_file(&setup.dir).unwrap();
        assert_eq!(saved, json!({ "version": 1, "apps": {} }));
    }

    /// Whether Music and the browser show a tap error.
    fn tap_errors(setup: &Setup) -> (bool, bool) {
        let failed = |key| app_named(setup, key).tap_error.is_some();
        (failed(MUSIC), failed("com.example.Browser"))
    }

    fn refusal() -> Option<TapError> {
        Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        })
    }

    /// Holds each `start_tap` from now on: its pids arrive, and it goes on with the answer sent.
    /// With the sender dropped no start is held.
    fn gate_tap_starts(
        setup: &Setup,
    ) -> (
        std::sync::mpsc::Receiver<Vec<u32>>,
        std::sync::mpsc::Sender<Option<TapError>>,
    ) {
        let (enter, entered) = std::sync::mpsc::channel();
        let (answers, answer) = std::sync::mpsc::channel();
        setup.source.0.lock().unwrap().tap_gate = Some(TapGate {
            entered: enter,
            answers: Arc::new(Mutex::new(answer)),
        });
        (entered, answers)
    }

    #[test]
    fn a_change_that_needs_no_tap_leaves_no_error_of_the_start_it_overtook() {
        type Undo = fn(&mut Setup);
        let undos: [(&str, Undo); 4] = [
            ("100 %", |setup| {
                setup.handle.set_volume(MUSIC, 100).unwrap()
            }),
            ("reset", |setup| {
                run(&mut setup.registry, RESET, json!({ "app": "Music" })).unwrap();
            }),
            ("reset all", |setup| {
                run(&mut setup.registry, RESET, json!({})).unwrap();
            }),
            ("reset volumes", |setup| setup.handle.reset_volumes()),
        ];
        for (index, (what, undo)) in undos.into_iter().enumerate() {
            let mut setup = setup(&format!("au-overtaken-start-{index}"));
            started(&mut setup);
            let (entered, answers) = gate_tap_starts(&setup);
            setup.handle.set_volume(MUSIC, 50).unwrap();
            let limit = Duration::from_secs(10);
            assert_eq!(entered.recv_timeout(limit).unwrap(), [200], "{what}");
            undo(&mut setup);
            answers.send(refusal()).unwrap();
            drained(&setup);
            let app = music(&setup);
            assert_eq!((app.volume, app.reason), (100, None), "{what}");
            assert!(app.tap_error.is_none(), "{what}");
        }
    }

    /// Music's volume as shown and as saved.
    fn shown_and_saved_volume(setup: &Setup) -> (u16, u16) {
        let store = VolumeStore::new(setup.dir.path().to_path_buf());
        let saved = store.load_all().unwrap().apps;
        let saved = saved.get(MUSIC).copied().unwrap_or_default();
        (music(setup).volume, saved.volume)
    }

    /// Changes Music from 100 % to 50 %, has `later` run while that tap starts, and refuses it
    /// and every tap after it.
    fn refused_after(name: &str, later: impl FnOnce(&mut Setup)) -> Setup {
        let mut setup = setup(name);
        started(&mut setup);
        let (entered, answers) = gate_tap_starts(&setup);
        setup.handle.set_volume(MUSIC, 50).unwrap();
        let limit = Duration::from_secs(10);
        assert_eq!(entered.recv_timeout(limit).unwrap(), [200]);
        later(&mut setup);
        setup.source.fail_taps(refusal());
        answers.send(refusal()).unwrap();
        drop(answers);
        drained(&setup);
        setup
    }

    #[test]
    fn a_refusal_that_undid_a_change_keeps_its_error_whatever_was_queued_meanwhile() {
        type Later = fn(&mut Setup);
        let queued: [(&str, Later); 6] = [
            ("another volume", |setup| {
                setup.handle.set_volume(MUSIC, 60).unwrap()
            }),
            ("master on", |setup| {
                setup.handle.set_master_equalizer_on(true)
            }),
            ("another output", |setup| {
                setup.handle.set_app_output(MUSIC, None).unwrap()
            }),
            ("master on and a curve", |setup| {
                setup.handle.set_master_equalizer_on(true);
                let rock = EqPreset::Rock.into();
                setup.handle.set_master_equalizer(rock).unwrap();
            }),
            ("a curve that goes again", |setup| {
                setup.handle.set_master_equalizer_on(true);
                let rock = EqPreset::Rock.into();
                setup.handle.set_master_equalizer(rock).unwrap();
                setup.handle.set_master_equalizer_on(false);
            }),
            ("a second refusal, then no output", |setup| {
                setup.handle.set_master_equalizer_on(true);
                setup.source.emit(scene(), None);
                let rock = EqPreset::Rock.into();
                setup.handle.set_master_equalizer(rock).unwrap();
            }),
        ];
        for (index, (what, later)) in queued.into_iter().enumerate() {
            let setup = refused_after(&format!("au-undone-{index}"), later);
            assert_eq!(shown_and_saved_volume(&setup), (100, 100), "{what}");
            assert_eq!(music(&setup).tap_error, refusal(), "{what}");
            assert!(music(&setup).reason.is_some(), "{what}");
            let reset = setup.handle.shared.reset(None, service::Apply::Async);
            assert_eq!(reset, Ok(vec![]), "{what}: back at the default, not stored");
        }
    }

    #[test]
    fn capture_allowed_after_a_queued_change_was_refused_too_clears_the_notice() {
        let setup = refused_after("au-undone-allowed", |setup| {
            setup.handle.set_volume(MUSIC, 60).unwrap()
        });
        let tries = || meter_tries(&setup);
        assert_eq!(tries(), 0, "not before the user asks");
        setup.handle.retry_refused_for(Duration::from_secs(30));
        wait_until("two tries while still refused", || tries() >= 2);
        assert_eq!(music(&setup).tap_error, refusal(), "the notice stays");
        setup.source.fail_taps(None);
        wait_until("allowed: the notice clears", || {
            music(&setup).tap_error.is_none()
        });
        assert_eq!(shown_and_saved_volume(&setup), (100, 100));
        assert!(setup.source.taps().is_empty(), "100 % needs no tap");
        nothing_scheduled(&setup, "nothing refused: no more tries");
        setup.handle.set_volume(MUSIC, 50).unwrap();
        drained(&setup);
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)]);
    }

    #[test]
    fn nothing_polls_with_a_refusal_alone_or_a_retry_alone() {
        let refused = refused_after("au-refused-idle", |setup| {
            setup.handle.set_volume(MUSIC, 60).unwrap()
        });
        let mut retrying = setup("au-retry-idle");
        started(&mut retrying);
        retrying.handle.retry_refused_for(Duration::from_secs(30));
        for (what, setup) in [("refused", refused), ("retrying", retrying)] {
            nothing_scheduled(&setup, what);
        }
    }

    #[test]
    fn a_change_after_a_refusal_starts_its_tap_while_the_retry_still_waits() {
        let setup = refused_after("au-undone-changed", |setup| {
            setup.handle.set_volume(MUSIC, 60).unwrap()
        });
        setup.handle.retry_refused_for(Duration::from_secs(30));
        drained(&setup);
        setup.source.fail_taps(None);
        setup.handle.set_volume(MUSIC, 50).unwrap();
        drained(&setup);
        assert_eq!(music(&setup).tap_error, None);
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)]);
        assert_eq!(music(&setup).volume, 50);
    }

    #[test]
    fn a_refused_app_that_quit_does_not_keep_the_notice_of_one_still_there() {
        let mut setup = setup("au-refused-quit");
        started(&mut setup);
        setup.source.fail_taps(refusal());
        let browser = "com.example.Browser";
        setup.handle.set_volume(MUSIC, 50).unwrap();
        setup.handle.set_volume(browser, 50).unwrap();
        drained(&setup);
        assert_eq!(tap_errors(&setup), (true, true));
        let mut left = scene();
        left.retain(|process| process.pid.0 != 200);
        setup.source.emit(left, Some("speakers"));
        drained(&setup);
        setup.source.fail_taps(None);
        setup.handle.retry_refused_for(Duration::from_secs(30));
        wait_until("the notice clears", || {
            app_named(&setup, browser).tap_error.is_none()
        });
    }

    #[test]
    fn capture_allowed_after_a_route_was_refused_plays_the_app_on_its_device() {
        let setup = with_devices("au-route-refused-allowed");
        setup.source.fail_taps(refusal());
        setup.handle.set_app_output(MUSIC, Some("desk")).unwrap();
        wait_until("both tries on the desk", || starts_on(&setup, &[200]) == 2);
        drained(&setup);
        assert_eq!(music(&setup).tap_error, refusal());
        setup.source.fail_taps(None);
        setup.handle.retry_refused_for(Duration::from_secs(30));
        wait_until("on the desk", || {
            setup.source.tap_outputs() == [(vec![200], "desk".to_string())]
        });
        drained(&setup);
        assert_eq!(music(&setup).tap_error, None);
    }

    #[test]
    fn a_retry_with_capture_allowed_leaves_a_refused_route_its_fallback() {
        let setup = with_devices("au-route-refused-fallback");
        setup.handle.set_volume(MUSIC, 50).unwrap();
        drained(&setup);
        let (_entered, answers) = gate_tap_starts(&setup);
        answers.send(refusal()).unwrap();
        answers.send(refusal()).unwrap();
        drop(answers);
        setup.handle.set_app_output(MUSIC, Some("desk")).unwrap();
        drained(&setup);
        assert_eq!(music(&setup).tap_error, refusal());
        setup.handle.retry_refused_for(Duration::from_secs(30));
        wait_until("a tap again", || !setup.source.taps().is_empty());
        assert_eq!(
            setup.source.tap_outputs(),
            [(vec![200], "speakers".to_string())]
        );
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)], "the volume stays");
    }

    #[test]
    fn a_command_whose_change_a_refusal_undid_answers_the_error() {
        let mut setup = setup("au-undone-answer");
        started(&mut setup);
        let (entered, answers) = gate_tap_starts(&setup);
        setup.handle.set_volume(MUSIC, 50).unwrap();
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let shared = setup.handle.shared.clone();
        let before = shared.replans_queued();
        let refuse = std::thread::spawn(move || {
            wait_until("the command's re-plan is queued", || {
                shared.replans_queued() > before
            });
            answers.send(refusal()).unwrap();
        });
        let args = json!({ "app": "Music", "volume": 60 });
        let answer = run(&mut setup.registry, SET, args);
        refuse.join().unwrap();
        let error = answer.unwrap_err().to_string();
        assert!(
            error.contains(&refusal().unwrap().to_string()),
            "the refusal is the error: {error}"
        );
        assert_eq!(shown_and_saved_volume(&setup), (100, 100));
    }

    #[test]
    fn the_error_of_an_undone_change_goes_with_the_next_change_or_a_tap_that_runs() {
        type Next = fn(&AudioHandle);
        let changes: [(&str, Next, u16, bool); 3] = [
            ("a volume", |to| to.set_volume(MUSIC, 40).unwrap(), 40, true),
            ("100 %", |to| to.set_volume(MUSIC, 100).unwrap(), 100, false),
            (
                "a master curve",
                |to| to.set_master_equalizer(EqPreset::Rock.into()).unwrap(),
                100,
                true,
            ),
        ];
        for (index, (what, next, volume, has_tap)) in changes.into_iter().enumerate() {
            let setup = refused_after(&format!("au-undone-goes-{index}"), |setup| {
                setup.handle.set_master_equalizer_on(true);
                setup.handle.set_volume(MUSIC, 60).unwrap();
            });
            assert_eq!(music(&setup).tap_error, refusal(), "{what}: before");
            setup.source.fail_taps(None);
            next(&setup.handle);
            drained(&setup);
            assert_eq!(music(&setup).tap_error, None, "{what}");
            assert_eq!(music(&setup).volume, volume, "{what}");
            let taps = setup.source.taps();
            let tapped = taps.iter().any(|tap| tap.0 == [200]);
            assert_eq!(tapped, has_tap, "{what}");
        }
    }

    #[test]
    fn a_start_queued_before_the_refusal_that_succeeds_clears_the_error() {
        let mut setup = setup("au-undone-then-runs");
        started(&mut setup);
        let (entered, answers) = gate_tap_starts(&setup);
        setup.handle.set_volume(MUSIC, 50).unwrap();
        let limit = Duration::from_secs(10);
        assert_eq!(entered.recv_timeout(limit).unwrap(), [200]);
        setup.handle.set_master_equalizer_on(true);
        let rock = EqPreset::Rock.into();
        setup.handle.set_master_equalizer(rock).unwrap();
        answers.send(refusal()).unwrap();
        wait_until("the error", || music(&setup).tap_error.is_some());
        drop(answers);
        drained(&setup);
        assert_eq!(music(&setup).tap_error, None);
        assert_eq!(starts_on(&setup, &[200]), 1, "the start after the refusal");
        assert_eq!(shown_and_saved_volume(&setup), (100, 100));
    }

    #[test]
    fn a_master_command_waits_for_no_start_when_every_follower_has_its_tap() {
        let browser = "com.example.Browser";
        let mut setup = setup("au-master-no-wait");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        setup
            .handle
            .set_equalizer(browser, EqPreset::Flat.into())
            .unwrap();
        setup
            .handle
            .set_master_equalizer(EqPreset::Rock.into())
            .unwrap();
        planned(&setup);
        let (entered, answers) = gate_tap_starts(&setup);
        setup
            .handle
            .set_equalizer(browser, EqPreset::Jazz.into())
            .unwrap();
        let limit = Duration::from_secs(10);
        assert_eq!(entered.recv_timeout(limit).unwrap(), [101, 102]);
        let pop = setup.handle.shared.set_master_equalizer(
            |master| master.with_choice(EqPreset::Pop),
            service::Apply::Wait,
        );
        assert_eq!(pop, Ok(setup.handle.master_equalizer()));
        drop(answers);
        drained(&setup);
        assert!(taps_playing(&setup, EqPreset::Pop.gains()).contains(&(vec![200], true)));
    }

    #[test]
    fn a_later_overtaken_start_leaves_no_error_after_an_undone_change_was_answered() {
        let setup = refused_after("au-undone-then-overtaken", |setup| {
            setup.handle.set_volume(MUSIC, 60).unwrap()
        });
        assert_eq!(music(&setup).tap_error, refusal());
        let (entered, answers) = gate_tap_starts(&setup);
        setup.handle.set_volume(MUSIC, 40).unwrap();
        let limit = Duration::from_secs(10);
        assert_eq!(entered.recv_timeout(limit).unwrap(), [200]);
        setup.handle.set_volume(MUSIC, 100).unwrap();
        answers.send(refusal()).unwrap();
        drained(&setup);
        assert_eq!(music(&setup).tap_error, None);
        assert_eq!(shown_and_saved_volume(&setup), (100, 100));
    }

    #[test]
    fn a_reset_during_a_start_that_is_refused_holds_and_is_what_is_saved() {
        type Step = fn(&AudioHandle);
        type Kept = (u16, Option<EqChoice>);
        let to_60: Step = |handle| handle.set_volume(MUSIC, 60).unwrap();
        let to_100: Step = |handle| handle.set_volume(MUSIC, 100).unwrap();
        let to_jazz: Step = |handle| handle.set_equalizer(MUSIC, EqPreset::Jazz.into()).unwrap();
        let one: Step = |handle| handle.reset(Some(MUSIC)).unwrap();
        let all: Step = |handle| handle.reset(None).unwrap();
        let volumes: Step = |handle| handle.reset_volumes();
        let plain = r#"{"volume":50,"muted":false}"#;
        let pop = r#"{"volume":50,"muted":false,"equalizer":"pop"}"#;
        let followed: Kept = (100, None);
        let kept: Kept = (100, Some(EqPreset::Pop.into()));
        for (index, (what, stored, change, reset, left, still_refused)) in [
            ("one app at 60 %", plain, to_60, one, followed, true),
            ("one app at 100 %", plain, to_100, one, followed, true),
            ("all apps", plain, to_60, all, followed, false),
            ("volumes, a follower", plain, to_60, volumes, followed, true),
            ("volumes at 60 %", pop, to_60, volumes, kept, true),
            ("volumes at 100 %", pop, to_100, volumes, kept, true),
            ("volumes, a new preset", pop, to_jazz, volumes, kept, true),
        ]
        .into_iter()
        .enumerate()
        {
            let file = format!(
                r#"{{"version":1,"apps":{{"{MUSIC}":{stored}}},"master_equalizer":"rock"}}"#
            );
            let name = format!("au-reset-in-start-{index}");
            let mut setup = saved_setup(&name, &file, native_boost());
            setup.source.fail_taps(refusal());
            setup.handle.set_master_equalizer_on(true);
            started(&mut setup);
            assert_eq!(music(&setup).volume, 50, "{what}: as saved");
            let (entered, answers) = gate_tap_starts(&setup);
            change(&setup.handle);
            let limit = Duration::from_secs(10);
            assert_eq!(entered.recv_timeout(limit).unwrap(), [200], "{what}");
            reset(&setup.handle);
            answers.send(refusal()).unwrap();
            drop(answers);
            drained(&setup);
            let app = music(&setup);
            assert_eq!((app.volume, app.equalizer_own), left, "{what}");
            assert_eq!(app.tap_error.is_some(), still_refused, "{what}");
            let store = VolumeStore::new(setup.dir.path().to_path_buf());
            let saved = store.load_all().unwrap().apps;
            let saved = saved.get(MUSIC).copied().unwrap_or_default();
            assert_eq!((saved.volume, saved.equalizer), left, "{what}: saved");
        }
    }

    #[test]
    fn a_command_that_waited_for_an_overtaken_start_answers_without_its_error() {
        let mut setup = setup("au-overtaken-answer");
        started(&mut setup);
        let (entered, answers) = gate_tap_starts(&setup);
        setup.handle.set_volume(MUSIC, 50).unwrap();
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let shared = setup.handle.shared.clone();
        let before = shared.replans_queued();
        let refuse = std::thread::spawn(move || {
            wait_until("the command's re-plan is queued", || {
                shared.replans_queued() > before
            });
            answers.send(refusal()).unwrap();
        });
        let args = json!({ "app": "Music", "volume": 100 });
        let answer = run(&mut setup.registry, SET, args).unwrap();
        refuse.join().unwrap();
        assert_eq!(answer["volume"], 100);
        assert_eq!(answer["reason"], Value::Null);
    }

    #[test]
    fn a_reset_of_all_clears_the_refusals_of_apps_that_only_followed_the_master() {
        let rock = r#"{"version":1,"apps":{},"master_equalizer":"rock"}"#;
        let mut setup = saved_setup("au-reset-followers", rock, native_boost());
        setup.source.fail_taps(refusal());
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        assert_eq!(tap_errors(&setup), (true, true), "no app gets the master");
        run(&mut setup.registry, RESET, json!({ "app": "Music" })).unwrap();
        drained(&setup);
        assert_eq!(
            tap_errors(&setup),
            (true, true),
            "nothing of its own to reset"
        );

        let tries = starts_on(&setup, &[200]);
        let reset = run(&mut setup.registry, RESET, json!({})).unwrap();
        assert_eq!(reset["reset"], json!([]), "none had a setting of its own");
        drained(&setup);
        assert_eq!(tap_errors(&setup), (false, false));
        assert!(music(&setup).reason.is_none());
        assert_eq!(starts_on(&setup, &[200]), tries, "flat needs no tap");
    }

    #[test]
    fn a_volume_reset_of_all_tries_the_kept_equalizer_again_and_no_unchanged_app() {
        let file = r#"{"version":1,"apps":{"com.apple.Music":{"volume":50,"muted":false,"equalizer":"pop"},"com.example.Browser":{"volume":100,"muted":false,"equalizer":"jazz"}}}"#;
        for allowed in [true, false] {
            let name = format!("au-reset-retry-{allowed}");
            let mut setup = saved_setup(&name, file, native_boost());
            setup.source.fail_taps(refusal());
            started(&mut setup);
            assert_eq!(tap_errors(&setup), (true, true));
            let tries = [&[200][..], &[101, 102]].map(|pids| starts_on(&setup, pids));
            if allowed {
                setup.source.fail_taps(None);
            }

            setup.handle.reset_volumes();
            drained(&setup);
            let app = music(&setup);
            assert_eq!(
                (app.volume, app.equalizer_own),
                (100, Some(EqPreset::Pop.into()))
            );
            assert_eq!(starts_on(&setup, &[200]), tries[0] + 1);
            assert_eq!(
                taps_playing(&setup, EqPreset::Pop.gains()).contains(&(vec![200], true)),
                allowed,
                "Pop is heard"
            );
            assert_eq!(
                tap_errors(&setup),
                (!allowed, true),
                "an error still true shows again, and the unchanged browser keeps its own"
            );
            assert_eq!(starts_on(&setup, &[101, 102]), tries[1]);
        }
    }

    #[test]
    fn a_reset_of_one_app_tries_the_master_again_for_it_alone() {
        for allowed in [true, false] {
            let name = format!("au-reset-one-{allowed}");
            let file = r#"{"version":1,"apps":{"com.apple.Music":{"volume":50,"muted":false}},"master_equalizer":"rock"}"#;
            let mut setup = saved_setup(&name, file, native_boost());
            setup.source.fail_taps(refusal());
            setup.handle.set_master_equalizer_on(true);
            started(&mut setup);
            assert_eq!(tap_errors(&setup), (true, true));
            if allowed {
                setup.source.fail_taps(None);
            }
            run(&mut setup.registry, RESET, json!({ "app": "Music" })).unwrap();
            drained(&setup);
            assert_eq!(tap_errors(&setup), (!allowed, true));
            let rock = taps_playing(&setup, EqPreset::Rock.gains());
            assert_eq!(rock.contains(&(vec![200], true)), allowed);
        }
    }

    #[test]
    fn without_an_app_equalizer_a_saved_master_plays_flat_is_refused_and_stays_in_the_file() {
        let mut setup = saved_setup(
            "au-master-eq-absent",
            r#"{"version":1,"apps":{"com.example.Browser":{"volume":100,"muted":false,"equalizer":"rock"}},"master_equalizer":"rock"}"#,
            native_boost().with(
                toolcrab_platform::Capability::AppEqualizer,
                toolcrab_platform::Support::Absent,
            ),
        );
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        assert!(
            setup.source.taps().is_empty(),
            "no tap for the master alone"
        );
        let app = music(&setup);
        assert_eq!(
            (app.equalizer, app.equalizer_bands),
            (EqChoice::default(), [0; 10])
        );
        let list = run(&mut setup.registry, LIST, json!({})).unwrap();
        for app in list.as_array().unwrap() {
            assert_eq!(
                (&app["equalizer"], &app["equalizer_bands"]),
                (&json!("flat"), &json!(vec![0; 10])),
                "{app}: nothing is played, neither the master nor a stored preset"
            );
        }
        let unsupported = toolcrab_platform::Unsupported("an equalizer for one app").to_string();
        for refused in [
            setup.handle.set_master_equalizer(EqPreset::Pop.into()),
            setup.handle.set_master_equalizer_band(0, 3),
            setup.handle.set_master_equalizer_bands(&[0; 10]),
            setup.handle.set_master_equalizer_points(falling_points(1)),
            setup.handle.follow_master_equalizer("com.apple.Music"),
        ] {
            assert_eq!(refused.unwrap_err(), unsupported);
        }
        let command = run(
            &mut setup.registry,
            MASTER_EQUALIZER,
            json!({ "preset": "pop" }),
        );
        assert_eq!(
            command.unwrap_err().message,
            format!(
                "command `{MASTER_EQUALIZER}` is not available on this system: it needs the \
                 `app_equalizer` capability"
            )
        );
        let status = run(&mut setup.registry, STATUS, json!({})).unwrap();
        assert_eq!(status["master_equalizer"], Value::Null);
        assert_eq!(status["master_equalizer_bands"], Value::Null);
        assert_eq!(status["master_equalizer_points"], Value::Null);
        assert_eq!(status["master_equalizer_on"], Value::Null);
        assert!(!setup.handle.master_equalizer_offered());
        setup.handle.set_balance("com.apple.Music", 50).unwrap();
        wait_until("balance tap", || setup.source.taps().len() == 1);
        assert!(
            setup.source.tap_equalizers()[0].2.is_flat(),
            "the tap plays flat"
        );
        wait_until("saved", || {
            saved_file(&setup.dir)
                .is_some_and(|file| file["apps"]["com.apple.Music"]["balance"] == 50)
        });
        let saved = saved_file(&setup.dir).unwrap();
        assert_eq!(
            (
                &saved["master_equalizer"],
                &saved["apps"]["com.example.Browser"]["equalizer"]
            ),
            (&json!("rock"), &json!("rock")),
            "kept for the system they came from"
        );
    }

    const ROCK_MASTER: &str = r#"{"version":1,"apps":{"com.example.Browser":{"volume":100,"muted":false,"equalizer":"jazz"}},"master_equalizer":"rock"}"#;

    #[test]
    fn a_master_that_is_off_plays_nowhere_stays_saved_and_turning_it_on_or_off_applies_at_once() {
        let mut setup = saved_setup("au-master-off", ROCK_MASTER, native_boost());
        assert!(!setup.handle.master_equalizer_on(), "off by default");
        started(&mut setup);
        let jazz = || taps_playing(&setup, EqPreset::Jazz.gains());
        wait_until("only the app's own curve plays", || {
            jazz() == [(vec![101, 102], true)]
        });
        drained(&setup);
        assert_eq!(jazz().len(), 1, "no tap for the master");
        let app = music(&setup);
        assert_eq!(
            (app.equalizer, app.equalizer_own, app.equalizer_bands),
            (EqChoice::default(), None, [0; BANDS]),
            "a following app is shown as it plays: flat"
        );
        assert_eq!(
            setup.handle.master_equalizer().choice,
            EqPreset::Rock.into()
        );

        setup.handle.set_master_equalizer_on(true);
        wait_until("the followers play the master", || {
            let rock = taps_playing(&setup, EqPreset::Rock.gains());
            rock.len() == 3
                && rock
                    .iter()
                    .all(|(pids, rock)| *rock != (*pids == [101, 102]))
        });
        assert_eq!(music(&setup).equalizer, EqPreset::Rock.into());
        assert_eq!(browser(&setup).equalizer, EqPreset::Jazz.into());

        setup.handle.set_master_equalizer_on(false);
        wait_until("only the app's own curve is left", || {
            jazz() == [(vec![101, 102], true)]
        });
        setup.handle.set_volume("com.apple.Music", 50).unwrap();
        wait_until("saved", || {
            saved_file(&setup.dir).unwrap()["apps"]["com.apple.Music"]["volume"] == 50
        });
        assert_eq!(
            saved_file(&setup.dir).unwrap()["master_equalizer"],
            "rock",
            "a save while off keeps the master"
        );
        let tap = setup.source.tap_equalizers();
        let music_tap = tap.iter().find(|(pids, ..)| *pids == [200]).unwrap();
        assert!(music_tap.2.is_flat(), "its volume tap plays flat");
    }

    #[test]
    fn the_masters_curve_and_points_play_only_while_on_and_an_apps_own_points_always() {
        let kept_points = r#""master_equalizer_points":[{"hz":100,"db":3,"q":1,"kind":"peak"}]"#;
        for (name, choice) in [
            ("points", EqChoice::Points),
            ("custom", EqChoice::Custom),
            ("rock", EqPreset::Rock.into()),
        ] {
            let mut setup = saved_setup(
                &format!("au-master-off-{name}"),
                &format!(
                    r#"{{"version":1,"apps":{{"com.example.Browser":{{"volume":100,"muted":false,"equalizer":"points","equalizer_points":[{{"hz":2500,"db":-4,"q":1,"kind":"peak"}}]}}}},"master_equalizer":"{name}","master_equalizer_custom":[0,5,0,0,0,0,0,0,0,0],{kept_points}}}"#
                ),
                native_boost(),
            );
            started(&mut setup);
            let handle = setup.handle.clone();
            let master = handle.master_equalizer();
            assert_eq!((master.choice, master.custom[1]), (choice, 5));
            assert_eq!(master.points, points(&[(100.0, 3.0)]), "{name}");
            let own = points(&[(2500.0, -4.0)]);
            let heard = |followers: Option<EqSetting>, own: EqPoints| {
                let taps = setup.source.tap_equalizers();
                taps.len() == followers.map_or(1, |_| 3)
                    && taps.iter().all(|(pids, _, heard)| {
                        if *pids == [101, 102] {
                            *heard == own.curve()
                        } else {
                            followers.is_some_and(|master| *heard == master.curve())
                        }
                    })
            };
            let shown = |app: AudioApp| (app.equalizer, app.equalizer_bands, app.equalizer_points);
            let flat = (EqChoice::default(), [0; BANDS], EqPoints::default());

            wait_until("off: only the app's own points", || heard(None, own));
            drained(&setup);
            assert!(heard(None, own), "{name}: no tap for the master");
            assert_eq!(shown(music(&setup)), flat, "{name}: a follower is flat");
            assert_eq!(browser(&setup).equalizer_points, own);

            handle.set_master_equalizer_on(true);
            wait_until("on: the followers play the master", || {
                heard(Some(master), own)
            });
            assert_eq!(
                shown(music(&setup)),
                (choice, master.bands(), master.playing_points()),
                "{name}"
            );

            handle.set_master_equalizer_on(false);
            wait_until("off again", || heard(None, own));
            assert_eq!(shown(music(&setup)), flat, "{name}");
            let moved = falling_points(2);
            handle
                .set_equalizer_points("com.example.Browser", moved)
                .unwrap();
            wait_until("an app's own points still change", || heard(None, moved));
            wait_until("saved", || {
                let app = &saved_file(&setup.dir).unwrap()["apps"]["com.example.Browser"];
                app["equalizer_points"] == json!(moved)
            });
            assert_eq!(handle.master_equalizer(), master, "{name}: kept");
            assert_eq!(saved_master_points(&setup), Some(master.points), "{name}");
            let command = run(
                &mut setup.registry,
                EQUALIZER,
                json!({ "app": "Browser", "points": "80:2" }),
            )
            .unwrap();
            assert_eq!(command["equalizer"], "points", "{name}");
        }
    }

    #[test]
    fn a_band_moved_on_a_follower_while_the_master_is_off_starts_from_flat() {
        let mut setup = saved_setup("au-master-off-band", ROCK_MASTER, native_boost());
        started(&mut setup);
        setup
            .handle
            .set_equalizer_band("com.apple.Music", 2, 4)
            .unwrap();
        let mut moved = [0; BANDS];
        moved[2] = 4;
        assert_eq!(music(&setup).equalizer_bands, moved);
    }

    #[test]
    fn the_master_command_is_refused_while_off_names_the_setting_and_status_says_if_it_plays() {
        let mut setup = saved_setup("au-master-off-command", ROCK_MASTER, native_boost());
        started(&mut setup);
        let set = |setup: &mut Setup, args: Value| run(&mut setup.registry, MASTER_EQUALIZER, args);
        for args in [
            json!({ "preset": "pop" }),
            json!({ "preset": "flat" }),
            json!({ "bands": "1,0,0,0,0,0,0,0,0,0" }),
            json!({ "preset": "points" }),
            json!({ "points": "100:3" }),
            json!({ "points": "" }),
        ] {
            let error = set(&mut setup, args.clone()).unwrap_err();
            assert!(
                error.message.contains("audio.master_equalizer_on"),
                "{args}: {error}"
            );
        }
        for refused in [
            setup.handle.set_master_equalizer(EqPreset::Pop.into()),
            setup.handle.set_master_equalizer_band(0, 3),
            setup.handle.set_master_equalizer_bands(&[0; 10]),
            setup.handle.set_master_equalizer_points(falling_points(1)),
            setup
                .handle
                .set_master_equalizer_points(EqPoints::default()),
        ] {
            assert!(refused.unwrap_err().contains("audio.master_equalizer_on"));
        }
        let status = run(&mut setup.registry, STATUS, json!({})).unwrap();
        assert_eq!(
            (&status["master_equalizer"], &status["master_equalizer_on"]),
            (&json!("rock"), &json!(false)),
            "nothing changed"
        );
        assert_eq!(
            status["master_equalizer_bands"],
            json!(rounded(EqPreset::Rock))
        );
        assert!(setup.handle.master_equalizer().points.is_empty());

        setup.handle.set_master_equalizer_on(true);
        let pop = set(&mut setup, json!({ "preset": "pop" })).unwrap();
        assert_eq!(pop["master_equalizer"], "pop");
        let status = run(&mut setup.registry, STATUS, json!({})).unwrap();
        assert_eq!(
            (&status["master_equalizer"], &status["master_equalizer_on"]),
            (&json!("pop"), &json!(true))
        );
        set(&mut setup, json!({ "preset": "flat" })).unwrap();
        assert!(
            setup.handle.master_equalizer_on(),
            "a flat master leaves the setting on"
        );
    }

    #[test]
    fn turning_the_master_on_tries_the_followers_refused_before_again() {
        let mut setup = saved_setup("au-master-on-again", ROCK_MASTER, native_boost());
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        wait_until("refused", || music(&setup).tap_error.is_some());
        setup.handle.set_master_equalizer_on(false);
        assert!(music(&setup).tap_error.is_none(), "its reason is gone");
        setup.source.fail_taps(None);
        setup.handle.set_master_equalizer_on(true);
        wait_until("Music plays the master", || {
            taps_playing(&setup, EqPreset::Rock.gains()).contains(&(vec![200], true))
        });
    }

    #[test]
    fn only_a_saved_master_that_is_not_flat_turns_the_setting_on_and_only_without_a_word() {
        let zeros = "0,0,0,0,0,0,0,0,0,0";
        let custom = |curve: &str| {
            format!(
                r#"{{"version":1,"apps":{{}},"master_equalizer":"custom","master_equalizer_custom":[{curve}]}}"#
            )
        };
        let points = |choice: &str, db: &str| {
            format!(
                r#"{{"version":1,"apps":{{}},"master_equalizer":"{choice}","master_equalizer_points":[{{"hz":100,"db":{db},"q":1,"kind":"peak"}}]}}"#
            )
        };
        for (what, file, on) in [
            ("no file", None, false),
            (
                "a flat master",
                Some(r#"{"version":1,"apps":{}}"#.to_string()),
                false,
            ),
            (
                "a kept curve under flat",
                Some(format!(
                    r#"{{"version":1,"apps":{{}},"master_equalizer_custom":[3,{}]}}"#,
                    &zeros[2..]
                )),
                false,
            ),
            ("a custom curve of zeros", Some(custom(zeros)), false),
            (
                "one band off zero",
                Some(custom("0,0,0,0,0,0,0,0,0,-1")),
                true,
            ),
            ("a preset", Some(ROCK_MASTER.to_string()), true),
            ("points", Some(points("points", "0.25")), true),
            ("a point of 0 dB", Some(points("points", "0")), false),
            ("points kept under flat", Some(points("flat", "3")), false),
            (
                "the points' choice without points",
                Some(r#"{"version":1,"apps":{},"master_equalizer":"points"}"#.to_string()),
                false,
            ),
            (
                "a curve kept under the points' choice",
                Some(format!(
                    r#"{{"version":1,"apps":{{}},"master_equalizer":"points","master_equalizer_custom":[3,{}]}}"#,
                    &zeros[2..]
                )),
                false,
            ),
            ("a broken file", Some("{".to_string()), false),
        ] {
            let dir = TempDir::new("au-master-turns-on");
            if let Some(text) = &file {
                std::fs::write(dir.path().join("volumes.json"), text).unwrap();
            }
            let store = VolumeStore::new(dir.path().to_path_buf());
            let mut settings = toolcrab_core::Settings::default();
            assert_eq!(turns_master_on(&settings, &store), on, "{what}");
            settings.set_key("audio", "listen_mic", true);
            assert_eq!(turns_master_on(&settings, &store), on, "{what}: other keys");
            for word in [true, false] {
                settings.set_key("audio", MASTER_ON_KEY, word);
                assert!(!turns_master_on(&settings, &store), "{what}, {word} stands");
            }
        }
    }

    #[test]
    fn letting_go_of_an_unread_config_saves_off_unless_the_user_chose_since() {
        let read = |settings: &toolcrab_core::Settings| {
            settings
                .section::<AudioSettings>("audio")
                .unwrap()
                .master_equalizer_on
        };
        let mut settings = toolcrab_core::Settings::default();
        AudioSettings::fill_unchosen_over(&mut settings, || None);
        assert!(settings.has_key("audio", MASTER_ON_KEY) && !read(&settings));
        settings.set_key("audio", MASTER_ON_KEY, true);
        AudioSettings::fill_unchosen_over(&mut settings, || None);
        assert!(read(&settings));
    }

    #[test]
    fn letting_go_of_an_unread_config_logs_only_a_saved_master_it_silences() {
        use toolcrab_core::testing::{capture_logs, logged_here};
        capture_logs();
        let flat = r#"{"version":1,"apps":{},"master_equalizer_custom":[3,0,0,0,0,0,0,0,0,0]}"#;
        let newer = ROCK_MASTER.replace(r#""version":1"#, r#""version":2"#);
        let mut lines = 0;
        for (what, file, word, silenced) in [
            ("a master that plays", Some(ROCK_MASTER), None, true),
            ("the user's off", Some(ROCK_MASTER), Some(false), false),
            ("the user's on", Some(ROCK_MASTER), Some(true), false),
            ("a curve kept under flat", Some(flat), None, false),
            ("no file", None, None, false),
            ("a broken file", Some("{"), None, false),
            (
                "a file of a newer version",
                Some(newer.as_str()),
                None,
                false,
            ),
        ] {
            let dir = TempDir::new("au-master-silenced");
            let path = dir.path().join("volumes.json");
            if let Some(text) = file {
                std::fs::write(&path, text).unwrap();
            }
            let store = VolumeStore::new(dir.path().to_path_buf());
            let mut settings = toolcrab_core::Settings::default();
            if let Some(word) = word {
                settings.set_key("audio", MASTER_ON_KEY, word);
            }
            AudioSettings::fill_unchosen_over(&mut settings, || store.peek_master());
            let on = settings.section::<AudioSettings>("audio").unwrap();
            assert_eq!(on.master_equalizer_on, word == Some(true), "{what}");
            lines += usize::from(silenced);
            let logged = logged_here();
            let ours = logged.iter().filter(|line| *line == MASTER_SILENCED);
            assert_eq!(ours.count(), lines, "{what}");
            assert_eq!(
                std::fs::read_to_string(&path).ok().as_deref(),
                file,
                "{what}: the file is only looked at"
            );
        }
        assert!(MASTER_SILENCED.contains(r#""Master equalizer" ([audio] master_equalizer_on)"#));
        let spec = crate::settings()
            .into_iter()
            .find(|spec| spec.key == MASTER_ON_KEY)
            .unwrap();
        assert_eq!(spec.label, "Master equalizer", "the name the line gives");
    }

    /// Emits `scene` with the processes `own` playing to those devices themselves and `output`
    /// the default one, and waits until the controller has planned the taps.
    pub(crate) fn plays_to(setup: &Setup, own: &[(u32, &str)], output: Option<&str>) {
        setup.source.0.lock().unwrap().own_outputs = own
            .iter()
            .map(|(pid, uid)| (*pid, uid.to_string()))
            .collect();
        setup.source.emit(scene(), output);
        drained(setup);
    }

    #[test]
    fn an_app_says_the_master_leaves_it_out_exactly_while_no_tap_is_made_for_it() {
        let mut setup = saved_setup("au-master-left-out", ROCK_MASTER, native_boost());
        started(&mut setup);
        let handle = setup.handle.clone();
        let check = |left_out: bool, tapped: bool, what: &str| {
            drained(&setup);
            let app = music(&setup);
            assert_eq!(app.master_left_out, left_out, "{what}");
            assert_eq!(gain_on(&setup, &[200]).is_some(), tapped, "{what}: its tap");
            for other in handle.apps().iter().filter(|app| app.name != "Music") {
                assert!(!other.master_left_out, "{what}: {}", other.name);
            }
        };
        let hdmi = [(200, "hdmi"), (520, "hdmi"), (101, "hdmi")];
        plays_to(&setup, &hdmi, Some("speakers"));
        check(false, false, "the master is off");
        handle.set_master_equalizer_on(true);
        check(true, false, "the master is on");
        handle.set_volume("com.apple.Music", 99).unwrap();
        check(false, true, "its own volume taps it");
        handle.set_volume("com.apple.Music", 100).unwrap();
        check(true, false, "100 % again");
        handle
            .set_equalizer("com.apple.Music", EqPreset::Flat.into())
            .unwrap();
        check(false, false, "its own flat curve needs no master");
        handle.follow_master_equalizer("com.apple.Music").unwrap();
        check(true, false, "it follows again");
        handle.set_master_equalizer(EqPreset::Flat.into()).unwrap();
        check(false, false, "a flat master");
        handle.set_master_equalizer(EqPreset::Rock.into()).unwrap();
        check(true, false, "a master that plays again");
        plays_to(&setup, &hdmi, Some("hdmi"));
        check(false, true, "its device is the default one now");
        plays_to(&setup, &hdmi, Some("speakers"));
        check(true, false, "the default moved away");
        plays_to(&setup, &[], Some("speakers"));
        check(false, true, "it plays to the default");
        handle.set_master_equalizer_on(false);
        plays_to(&setup, &hdmi, Some("speakers"));
        check(false, false, "off again");
    }

    /// Holds the controller in a balance set to `balance` until the permit is sent.
    fn hold_controller(setup: &Setup, balance: i32) -> std::sync::mpsc::Sender<()> {
        let (entered, permit) = gate_balance_sets(setup);
        setup.handle.set_output_balance(balance).unwrap();
        let wait = Duration::from_secs(10);
        entered.recv_timeout(wait).expect("the set started");
        setup.source.0.lock().unwrap().balance_gate = None;
        permit
    }

    #[test]
    fn a_change_answers_with_what_the_new_plan_shows() {
        type Before = fn(&AudioHandle) -> Result<(), String>;
        let own_pop: Before = |handle| handle.set_equalizer(MUSIC, EqPreset::Pop.into());
        let quieter: Before = |handle| handle.set_volume(MUSIC, 99);
        let to_the_right: Before = |handle| handle.set_balance(MUSIC, 40);
        let muted: Before = |handle| handle.set_muted(MUSIC, true);
        let following: Before = |handle| handle.follow_master_equalizer(MUSIC);
        let mut setup = saved_setup("au-answer-settled", ROCK_MASTER, native_boost());
        setup.source.0.lock().unwrap().balance = Some(0.5);
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        plays_to(&setup, &[(200, "hdmi")], Some("speakers"));
        for (turn, (before, tapped, command, args, left_out)) in [
            (
                own_pop,
                true,
                EQUALIZER,
                json!({ "preset": "default" }),
                true,
            ),
            (quieter, true, SET, json!({ "volume": 100 }), true),
            (to_the_right, true, BALANCE, json!({ "balance": 0 }), true),
            (muted, true, MUTE, json!({ "muted": false }), true),
            (
                following,
                false,
                EQUALIZER,
                json!({ "preset": "flat" }),
                false,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            before(&setup.handle).unwrap();
            drained(&setup);
            let what = format!("{command} {args}");
            assert_eq!(gain_on(&setup, &[200]).is_some(), tapped, "{what}");
            assert_eq!(music(&setup).master_left_out, !tapped, "{what}");

            let permit = hold_controller(&setup, 10 + turn as i32);
            let shared = setup.handle.shared.clone();
            let queued = shared.replans_queued();
            let release = std::thread::spawn(move || {
                wait_until("the command's re-plan is queued", || {
                    shared.replans_queued() > queued
                });
                permit.send(()).unwrap();
            });
            let mut args = args;
            args["app"] = json!("Music");
            let answer = run(&mut setup.registry, command, args).unwrap();
            release.join().unwrap();
            assert_eq!(answer["master_left_out"], left_out, "{what}");
            assert_eq!(answer["equalizer_bands"], json!(vec![0; BANDS]), "{what}");
        }
    }

    #[test]
    fn a_busy_controller_holds_an_answer_for_a_while_and_a_ui_change_not_at_all() {
        let mut setup = with_balance("au-answer-bounded", Some(0.5));
        setup.handle.set_volume(MUSIC, 50).unwrap();
        drained(&setup);
        let permit = hold_controller(&setup, 30);
        let fastest = [60, 61, 62].map(|volume| {
            let asked = Instant::now();
            setup.handle.set_volume(MUSIC, volume).unwrap();
            asked.elapsed()
        });
        let fastest = fastest.into_iter().min().unwrap();
        assert!(fastest < Duration::from_millis(200), "the UI never waits");
        let args = json!({ "app": "Music", "volume": 70 });
        let asked = Instant::now();
        let answer = run(&mut setup.registry, SET, args).unwrap();
        let held = asked.elapsed();
        assert_eq!(
            answer["volume"], 70,
            "it holds, so the late plan is no error"
        );
        assert!(held >= Duration::from_millis(250), "waited only {held:?}");
        assert!(held < Duration::from_secs(2), "waited {held:?}");
        permit.send(()).unwrap();
        drained(&setup);
        assert_eq!(music(&setup).volume, 70);
    }

    #[test]
    fn the_list_gives_the_masters_curve_only_for_an_app_it_reaches() {
        let points = r#"{"version":1,"apps":{},"master_equalizer":"points","master_equalizer_points":[{"hz":100,"db":3,"q":1,"kind":"peak"}]}"#;
        for (name, file) in [("au-list-rock", ROCK_MASTER), ("au-list-points", points)] {
            let mut setup = saved_setup(name, file, native_boost());
            started(&mut setup);
            let handle = setup.handle.clone();
            let check =
                |setup: &mut Setup, choice: &str, curve: bool, left_out: bool, what: &str| {
                    drained(setup);
                    let apps = run(&mut setup.registry, LIST, json!({})).unwrap();
                    let mut apps = apps.as_array().unwrap().iter();
                    let row = apps.find(|row| row["name"] == "Music").unwrap();
                    assert_eq!(row["equalizer"], choice, "{name}: {what}");
                    let flat = row["equalizer_bands"] == json!(vec![0; BANDS])
                        && row["equalizer_points"] == json!([]);
                    assert_eq!(flat, !curve, "{name}: {what}: {row}");
                    assert_eq!(row["equalizer_points_left_out"], json!([]), "{what}");
                    assert_eq!(row["master_left_out"], left_out, "{name}: {what}");
                };
            check(&mut setup, "default", false, false, "the master is off");
            handle.set_master_equalizer_on(true);
            check(
                &mut setup,
                "default",
                true,
                false,
                "it plays on the default device",
            );
            plays_to(&setup, &[(200, "hdmi")], Some("speakers"));
            check(
                &mut setup,
                "default",
                false,
                true,
                "it plays on its own device",
            );
            handle.set_equalizer(MUSIC, EqPreset::Pop.into()).unwrap();
            check(
                &mut setup,
                "pop",
                true,
                false,
                "its own preset taps it there",
            );
            handle.follow_master_equalizer(MUSIC).unwrap();
            check(&mut setup, "default", false, true, "it follows again");
            handle.set_master_equalizer_on(false);
            check(&mut setup, "default", false, false, "off again");
        }
    }

    #[test]
    fn a_failed_tap_lists_an_own_curve_and_not_the_masters() {
        for own in [false, true] {
            let mut setup = saved_setup(
                &format!("au-list-failed-{own}"),
                ROCK_MASTER,
                native_boost(),
            );
            started(&mut setup);
            if own {
                let pop = EqPreset::Pop.into();
                setup.handle.set_equalizer(MUSIC, pop).unwrap();
                drained(&setup);
            }
            let mut app = music(&setup);
            app.tap_error = Some(TapError::ProcessesGone);
            app.equalizer_bands = [3; BANDS];
            let row = app_json(&app, None, None);
            assert_eq!(row["equalizer"], if own { "pop" } else { "default" });
            let bands = if own { [3; BANDS] } else { [0; BANDS] };
            assert_eq!(row["equalizer_bands"], json!(bands));
            assert_eq!(row["master_left_out"], false, "the reason says why");
        }
    }

    #[test]
    fn without_an_output_device_the_master_leaves_its_followers_out() {
        let mut setup = saved_setup("au-master-no-output", ROCK_MASTER, native_boost());
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        drained(&setup);
        assert!(!music(&setup).master_left_out);
        plays_to(&setup, &[], None);
        assert!(gain_on(&setup, &[200]).is_none());
        assert!(music(&setup).master_left_out);
        plays_to(&setup, &[], Some("speakers"));
        assert!(gain_on(&setup, &[200]).is_some());
        assert!(!music(&setup).master_left_out);
    }

    #[test]
    fn a_listener_that_reads_at_each_notice_ends_with_what_the_new_plan_shows() {
        type Shown = fn(&AudioApp) -> bool;
        type Before = fn(&Setup);
        let cases: [(&str, Before, Shown); 3] = [
            (
                "left out",
                |setup| plays_to(setup, &[(200, "hdmi")], Some("speakers")),
                |app| app.master_left_out,
            ),
            (
                "refused",
                |setup| {
                    setup.source.fail_taps(Some(TapError::Refused {
                        step: "create the tap",
                        status: 1,
                    }))
                },
                |app| app.tap_error.is_some() && app.reason.is_some(),
            ),
            (
                "not in effect",
                |setup| {
                    let source = setup.source.clone();
                    setup.source.0.lock().unwrap().on_start = Some(Box::new(move || {
                        let problem = Some(toolcrab_platform::BoostProblem::Helper);
                        source.tap_meter_on(&[200]).set_boost_problem(problem);
                    }));
                },
                |app| app.boost_problem.is_some() && app.reason.is_some(),
            ),
        ];
        for (index, (what, before, shown)) in cases.into_iter().enumerate() {
            let mut setup = saved_setup(
                &format!("au-notice-after-plan-{index}"),
                ROCK_MASTER,
                native_boost(),
            );
            started(&mut setup);
            before(&setup);
            drained(&setup);
            assert!(!shown(&music(&setup)), "{what}: not before");
            let (seen, notices) = std::sync::mpsc::channel();
            let shared = setup.handle.shared.clone();
            setup.handle.on_change(move || {
                let app = shared.apps().into_iter().find(|app| app.name == "Music");
                let _ = seen.send(app.is_some_and(|app| shown(&app)));
            });
            for on in [true, false] {
                setup.handle.set_master_equalizer_on(on);
                let limit = Instant::now() + Duration::from_secs(5);
                loop {
                    let left = limit.saturating_duration_since(Instant::now());
                    let state = notices.recv_timeout(left);
                    let state = state.unwrap_or_else(|_| panic!("{what}: no notice shows {on}"));
                    if state == on {
                        break;
                    }
                }
                drained(&setup);
                assert_eq!(shown(&music(&setup)), on, "{what}");
                while notices.try_recv().is_ok() {}
            }
        }
    }

    #[test]
    fn master_equalizer_on_is_off_by_default_and_survives_a_save_and_load() {
        let dir = TempDir::new("au-master-setting");
        let path = dir.path().join("config.toml");
        let read = |settings: &toolcrab_core::Settings| {
            settings
                .section::<AudioSettings>("audio")
                .map(|section| section.master_equalizer_on)
        };
        let mut settings = toolcrab_core::Settings::default();
        assert!(!read(&settings).unwrap(), "off without a section");
        settings.set_key("audio", "listen_mic", true);
        assert!(!read(&settings).unwrap(), "off when the key is missing");
        for on in [true, false] {
            settings.set_key("audio", "master_equalizer_on", on);
            settings.save(&path).unwrap();
            let loaded = toolcrab_core::Settings::load(&path).unwrap();
            assert_eq!(read(&loaded).unwrap(), on);
            assert!(loaded.section::<AudioSettings>("audio").unwrap().listen_mic);
        }
        settings.set_key("audio", "master_equalizer_on", "yes");
        assert!(
            read(&settings).is_err(),
            "not a bool: the caller uses the default"
        );
        let spec = crate::settings()
            .into_iter()
            .find(|spec| spec.key == "master_equalizer_on")
            .unwrap();
        assert_eq!((spec.section, spec.default), ("audio", json!(false)));
        assert!(matches!(spec.kind, Kind::Bool));
    }

    #[test]
    fn a_master_curve_alone_leaves_an_app_that_plays_to_its_own_device_there() {
        let mut setup = setup("au-master-eq-elsewhere");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        let own = [(101, "speakers"), (102, "speakers"), (200, "hdmi")];
        setup.source.0.lock().unwrap().own_outputs =
            own.map(|(pid, uid)| (pid, uid.to_string())).into();
        let handle = setup.handle.clone();
        handle.set_master_equalizer(EqPreset::Rock.into()).unwrap();
        wait_until("the followers on the speakers tapped", || {
            setup.source.taps().len() == 2
        });
        drained(&setup);
        assert!(
            gain_on(&setup, &[200]).is_none(),
            "Music plays to HDMI: no tap moves it to the speakers"
        );
        assert!(gain_on(&setup, BROWSER).is_some());

        handle
            .set_equalizer("com.apple.Music", EqPreset::Pop.into())
            .unwrap();
        wait_until("an own preset taps as before", || {
            gain_on(&setup, &[200]).is_some()
        });
        handle.follow_master_equalizer("com.apple.Music").unwrap();
        wait_until("following again: untapped", || {
            gain_on(&setup, &[200]).is_none()
        });
        handle.set_volume("com.apple.Music", 50).unwrap();
        wait_until("an own volume taps as before", || {
            gain_on(&setup, &[200]) == Some(0.25)
        });
        handle.set_volume("com.apple.Music", 100).unwrap();
        wait_until("100 % again: untapped", || {
            gain_on(&setup, &[200]).is_none()
        });

        setup.source.0.lock().unwrap().own_outputs.clear();
        setup.source.emit(scene(), Some("speakers"));
        wait_until("back on the speakers: tapped", || {
            gain_on(&setup, &[200]).is_some()
        });
    }

    #[test]
    fn a_refused_master_change_is_the_error_and_a_later_one_taps() {
        let mut setup = setup("au-master-eq-refused");
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 1,
        }));
        let master =
            |setup: &mut Setup, args: Value| run(&mut setup.registry, MASTER_EQUALIZER, args);
        let refused = master(&mut setup, json!({ "preset": "rock" })).unwrap_err();
        assert!(
            refused.message.contains("create the tap"),
            "{}",
            refused.message
        );
        assert_eq!(setup.handle.master_equalizer(), EqSetting::default());
        drained(&setup);
        assert!(setup.source.taps().is_empty(), "the master is flat again");

        setup.source.fail_taps(None);
        let rock = master(&mut setup, json!({ "preset": "rock" })).unwrap();
        assert_eq!(rock["master_equalizer"], "rock");
        assert_eq!(
            setup.handle.master_equalizer().choice,
            EqPreset::Rock.into()
        );
        wait_until("every follower tapped", || setup.source.taps().len() == 3);
    }

    #[test]
    fn a_device_volume_change_reads_its_db_at_once() {
        use AudioSide::*;
        let setup = with_mic("au-device-volume-change");
        setup
            .source
            .0
            .lock()
            .unwrap()
            .volume_dbs
            .insert(Output, -20.0);
        setup.handle.set_device_volume(Output, 0.3).unwrap();
        wait_until("the new dB", || {
            setup.handle.device_volume_db(Output) == Some(-20.0)
        });
        setup.source.0.lock().unwrap().volume_dbs.clear();
        setup.handle.set_device_volume(Output, 0.5).unwrap();
        wait_until("no dB scale: no note", || {
            setup.handle.device_volume_db(Output).is_none()
        });
    }

    #[test]
    fn app_balances_are_clamped_and_a_missing_one_is_refused() {
        let mut setup = setup("au-app-balance-clamp");
        started(&mut setup);
        let set = |setup: &mut Setup, balance: Value| {
            run(
                &mut setup.registry,
                BALANCE,
                json!({ "app": "Music", "balance": balance }),
            )
        };
        assert!(
            set(&mut setup, json!(250)).is_err(),
            "the command checks the range"
        );
        assert!(set(&mut setup, json!(-101)).is_err());
        assert_eq!(set(&mut setup, json!(100)).unwrap()["balance"], 100);
        assert_eq!(setup.source.tap_balances(), [(vec![200], 1.0, 1.0)]);
        assert_eq!(set(&mut setup, json!(-100)).unwrap()["balance"], -100);
        assert_eq!(setup.source.tap_balances(), [(vec![200], 1.0, -1.0)]);
        setup.handle.set_balance("com.apple.Music", 250).unwrap();
        assert_eq!(music(&setup).balance, 100);
        setup
            .handle
            .set_balance("com.apple.Music", i64::MIN)
            .unwrap();
        assert_eq!(music(&setup).balance, -100);
        assert_eq!(
            set(&mut setup, json!(-5)).unwrap()["balance"],
            -5,
            "just outside the snap"
        );
        assert!(set(&mut setup, json!("left")).is_err());
        assert!(set(&mut setup, json!(null)).is_err());
        assert_eq!(music(&setup).balance, -5, "a refused value changes nothing");
        let zoom = run(
            &mut setup.registry,
            BALANCE,
            json!({ "app": "us.zoom.xos", "balance": 50 }),
        );
        assert!(zoom.unwrap_err().message.contains("call app"));
    }

    /// What each `start_tap` on `pids` was given: gain, relative, balance.
    fn started_levels(setup: &Setup, pids: &[u32]) -> Vec<(f32, bool, f32)> {
        let state = setup.source.0.lock().unwrap();
        state
            .started
            .iter()
            .zip(&state.started_levels)
            .filter(|(started, _)| started.as_slice() == pids)
            .map(|(_, level)| (level.gain, level.relative, level.balance))
            .collect()
    }

    #[test]
    fn a_tap_starts_with_the_balance_of_its_app_each_time_it_is_made() {
        for balance in [100, 40, 0, -100] {
            let mut setup = setup(&format!("au-start-balance{balance}"));
            started(&mut setup);
            setup.handle.set_volume("com.apple.Music", 50).unwrap();
            planned(&setup);
            setup
                .handle
                .set_balance("com.apple.Music", balance)
                .unwrap();
            planned(&setup);
            let level = (0.25, false, balance as f32 / 100.0);

            setup.source.emit(scene(), Some("headphones"));
            wait_until("a tap for the new device", || {
                started_levels(&setup, &[200]).len() == 2
            });
            planned(&setup);
            starve(&setup.source.tap_meter(&[200]));
            wait_until("a tap for the starved one", || {
                started_levels(&setup, &[200]).len() == 3
            });
            assert_eq!(
                started_levels(&setup, &[200])[1..],
                [level, level],
                "{balance}"
            );
        }
    }

    #[test]
    fn the_first_tap_of_an_app_starts_with_its_balance() {
        let mut setup = setup("au-first-balance");
        started(&mut setup);
        setup.handle.set_balance("com.apple.Music", 100).unwrap();
        wait_until("balance tap", || setup.source.taps().len() == 1);
        assert_eq!(started_levels(&setup, &[200]), [(1.0, false, 1.0)]);
    }

    #[test]
    fn a_relative_tap_starts_with_a_balance_set_after_it_was_planned() {
        let (mut setup, ducking) = ducked_at_once("au-relative-balance");
        ducking.set(Some(0.5));
        wait_until("lowered", || gain_on(&setup, BROWSER).is_some());
        set_volume(&mut setup, "Music", 50);
        planned(&setup);
        let before = started_levels(&setup, BROWSER);
        assert_eq!(before, [(before[0].0, true, 0.0)], "ducked only");

        let handle = setup.handle.clone();
        setup.source.0.lock().unwrap().on_start = Some(Box::new(move || {
            handle.set_balance("com.example.Browser", -70).unwrap();
        }));
        setup.source.emit(scene(), Some("headphones"));
        wait_until("made again", || started_levels(&setup, BROWSER).len() == 2);
        let (_, relative, balance) = started_levels(&setup, BROWSER)[1];
        assert_eq!((relative, balance), (true, -0.7));
    }

    #[test]
    fn volume_and_balance_combine_and_each_reset_keeps_the_other_where_it_should() {
        let mut setup = setup("au-app-balance-volume");
        started(&mut setup);
        setup.handle.set_balance("com.apple.Music", 40).unwrap();
        wait_until("balance tap", || setup.source.taps().len() == 1);
        setup.handle.set_volume("com.apple.Music", 50).unwrap();
        assert_eq!(setup.source.tap_balances(), [(vec![200], 0.25, 0.4)]);
        setup.handle.set_muted("com.apple.Music", true).unwrap();
        assert_eq!(setup.source.tap_balances(), [(vec![200], 0.0, 0.4)]);
        setup.handle.reset_volume("com.apple.Music").unwrap();
        assert_eq!(setup.source.tap_balances(), [(vec![200], 1.0, 0.4)]);
        assert_eq!((music(&setup).volume, music(&setup).balance), (100, 40));
        setup.handle.set_balance("com.apple.Music", 0).unwrap();
        wait_until("tap removed", || setup.source.taps().is_empty());
        setup.handle.set_balance("com.apple.Music", -60).unwrap();
        setup.handle.set_volume("com.apple.Music", 80).unwrap();
        wait_until("tap again", || setup.source.taps().len() == 1);
        run(&mut setup.registry, RESET, json!({ "app": "Music" })).unwrap();
        wait_until("tap removed again", || setup.source.taps().is_empty());
        assert_eq!((music(&setup).volume, music(&setup).balance), (100, 0));
    }

    #[test]
    fn a_failed_balance_tap_is_reported_and_the_balance_restored() {
        let mut setup = setup("au-app-balance-fail");
        started(&mut setup);
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 7,
        }));
        let error = run(
            &mut setup.registry,
            BALANCE,
            json!({ "app": "Music", "balance": 70 }),
        )
        .unwrap_err();
        assert!(error.message.contains("refused"), "{}", error.message);
        let music = music(&setup);
        assert_eq!(music.balance, 0, "the failed change was put back");
        assert!(matches!(music.tap_error, Some(TapError::Refused { .. })));
        assert_eq!(setup.handle.saved_count(), 0);
        assert!(
            saved_file(&setup.dir).is_none_or(|file| file["apps"].get("com.apple.Music").is_none()),
            "nothing remembered"
        );
    }

    #[test]
    fn app_balances_are_remembered_across_a_restart() {
        let mut setup = setup("au-app-balance-restart");
        started(&mut setup);
        run(
            &mut setup.registry,
            BALANCE,
            json!({ "app": "Music", "balance": -45 }),
        )
        .unwrap();
        assert_eq!(
            saved_file(&setup.dir).unwrap()["apps"]["com.apple.Music"],
            json!({ "volume": 100, "muted": false, "balance": -45 })
        );
        setup.registry.sync(&|_| false);
        assert!(setup.source.taps().is_empty(), "stopped");
        started(&mut setup);
        wait_until("tap after restart", || {
            setup.source.tap_balances() == [(vec![200], 1.0, -0.45)]
        });
        assert_eq!(music(&setup).balance, -45);
    }

    #[derive(Default)]
    struct PlayersState {
        players: Vec<service::PlayerFacts>,
        commands: Vec<(String, toolcrab_platform::PlayerCommand)>,
    }

    #[derive(Clone, Default)]
    pub(crate) struct FakePlayers(Arc<Mutex<PlayersState>>);

    impl service::Players for FakePlayers {
        fn list(&self) -> Result<Vec<service::PlayerFacts>, String> {
            Ok(self.0.lock().unwrap().players.clone())
        }

        fn command(
            &self,
            id: &str,
            command: toolcrab_platform::PlayerCommand,
        ) -> Result<(), String> {
            self.0
                .lock()
                .unwrap()
                .commands
                .push((id.to_string(), command));
            Ok(())
        }
    }

    impl FakePlayers {
        /// How many commands the players got.
        pub(crate) fn commands(&self) -> usize {
            self.0.lock().unwrap().commands.len()
        }

        fn set_status(&self, id: &str, status: toolcrab_platform::PlaybackStatus) {
            for facts in &mut self.0.lock().unwrap().players {
                if facts.player.id == id {
                    facts.player.status = status;
                }
            }
        }
    }

    const BROWSER_PLAYER: &str = "org.mpris.MediaPlayer2.browser.instance_1_42";

    fn media_player(
        id: &str,
        pid: u32,
        status: toolcrab_platform::PlaybackStatus,
    ) -> service::PlayerFacts {
        service::PlayerFacts {
            player: toolcrab_platform::MediaPlayer {
                id: id.into(),
                pid: Some(Pid(pid)),
                desktop_entry: None,
                identity: None,
                status,
            },
            owner: owners(Pid(pid)),
            group: None,
        }
    }

    pub(crate) fn with_players(name: &str) -> (Setup, FakePlayers) {
        use toolcrab_platform::PlaybackStatus::*;
        let players = FakePlayers::default();
        players.0.lock().unwrap().players = vec![
            media_player(BROWSER_PLAYER, 100, Playing),
            media_player("org.mpris.MediaPlayer2.vlc", 777, Paused),
        ];
        let mut setup = setup(name);
        let dir = setup.dir.path().to_path_buf();
        let feature = AudioFeature {
            fake: Some((setup.source.clone(), Arc::new(owners), dir)),
            fake_players: Some(Arc::new(players.clone())),
            ..AudioFeature::default()
        };
        setup.handle = feature.audio_handle();
        setup.registry = Registry::default();
        setup.registry.register(Box::new(feature));
        (setup, players)
    }

    fn playback(setup: &Setup, name: &str) -> Option<service::Playback> {
        setup
            .handle
            .apps()
            .into_iter()
            .find(|app| app.name == name)
            .and_then(|app| app.playback)
    }

    #[test]
    fn each_app_gets_its_own_player_and_the_button_commands_only_it() {
        let (mut setup, players) = with_players("au-players");
        started(&mut setup);
        wait_until("the browser's player", || {
            playback(&setup, "Browser").is_some()
        });
        let browser = playback(&setup, "Browser").unwrap();
        assert_eq!(
            browser.player, BROWSER_PLAYER,
            "the main process plays for its helpers"
        );
        assert!(browser.playing);
        assert_eq!(playback(&setup, "Music"), None, "no player of its own");
        assert_eq!(
            playback(&setup, "proc600"),
            None,
            "a daemon without a player"
        );

        setup.handle.toggle_playback(&browser).unwrap();
        wait_until("the pause is shown", || {
            playback(&setup, "Browser").is_some_and(|shown| !shown.playing)
        });
        assert_eq!(
            players.0.lock().unwrap().commands,
            [(
                BROWSER_PLAYER.to_string(),
                toolcrab_platform::PlayerCommand::Pause
            )],
            "vlc, though paused and remembered nowhere, is not touched"
        );
        let paused = playback(&setup, "Browser").unwrap();
        setup.handle.toggle_playback(&paused).unwrap();
        wait_until("the second command", || {
            players.0.lock().unwrap().commands.len() == 2
        });
        assert_eq!(
            players.0.lock().unwrap().commands[1].1,
            toolcrab_platform::PlayerCommand::Play
        );
    }

    #[test]
    fn a_pause_in_the_apps_own_window_shows_on_the_next_read() {
        let (mut setup, players) = with_players("au-players-follow");
        started(&mut setup);
        wait_until("the browser's player", || {
            playback(&setup, "Browser").is_some_and(|shown| shown.playing)
        });
        players.set_status(BROWSER_PLAYER, toolcrab_platform::PlaybackStatus::Paused);
        let asked = setup.handle.shared.player_reads_asked();
        setup.handle.refresh_players();
        setup.handle.refresh_players();
        assert_eq!(
            setup.handle.shared.player_reads_asked(),
            asked + 1,
            "the mixer's tick asks at most every 2 s"
        );
        wait_until("the paused state", || {
            playback(&setup, "Browser").is_some_and(|shown| !shown.playing)
        });
        players.set_status(BROWSER_PLAYER, toolcrab_platform::PlaybackStatus::Playing);
        setup.source.emit(scene(), Some("speakers"));
        wait_until("an audio change reads at once", || {
            playback(&setup, "Browser").is_some_and(|shown| shown.playing)
        });
    }

    #[test]
    fn without_players_no_app_has_a_button() {
        let mut setup = setup("au-no-players");
        started(&mut setup);
        assert!(setup.handle.apps().iter().all(|app| app.playback.is_none()));
        let made_up = service::Playback {
            player: BROWSER_PLAYER.into(),
            status: toolcrab_platform::PlaybackStatus::Playing,
            playing: true,
        };
        assert!(setup.handle.toggle_playback(&made_up).is_err());
    }

    #[test]
    fn stopping_the_feature_forgets_the_players() {
        let (mut setup, _players) = with_players("au-players-stop");
        started(&mut setup);
        wait_until("the browser's player", || {
            playback(&setup, "Browser").is_some()
        });
        assert!(setup.registry.sync(&|_| false).is_empty());
        assert!(setup.handle.apps().is_empty());
        let made_up = service::Playback {
            player: BROWSER_PLAYER.into(),
            status: toolcrab_platform::PlaybackStatus::Paused,
            playing: false,
        };
        assert!(
            setup.handle.toggle_playback(&made_up).is_err(),
            "the thread is gone"
        );
    }

    /// Speakers and a microphone at 40 % / 50 %, two inputs, Music (200) playing.
    fn with_mic(name: &str) -> Setup {
        let mut setup = setup(name);
        {
            let mut state = setup.source.0.lock().unwrap();
            state.output_volume = Some(0.4);
            state.inputs = vec![device("mic", "Built-in Mic"), device("usb", "USB Mic")];
            state.default_input = Some("mic".into());
            state.input_volume = Some(0.5);
        }
        start(&mut setup);
        setup
            .source
            .emit(vec![process(200, None, true)], Some("speakers"));
        wait_until("input", || setup.handle.inputs().1.is_some());
        setup.handle.set_device_controls_open(true);
        setup
    }

    /// Renews the panel's lease, as the shown sound panel does, until `done` (3 s at most).
    fn keep_panel_until(setup: &Setup, what: &str, done: impl Fn() -> bool) {
        renew_until(what, || setup.handle.keep_panel(), done);
    }

    /// Asserts that the controller does not look for the answer to a microphone prompt, with the
    /// panel shown.
    fn no_answer_poll(setup: &Setup, what: &str) {
        setup.handle.shared.hold_panel(Duration::from_secs(60));
        let wake = setup.handle.shared.next_wake();
        assert!(
            wake.is_none_or(|wake| wake > service::ANSWER_POLL),
            "{what}: {wake:?}"
        );
    }

    /// Asserts `check` after each of three whole re-plans with the panel shown.
    fn stays_while_shown(setup: &Setup, check: impl Fn() -> bool, what: &str) {
        for _ in 0..3 {
            setup.handle.shared.hold_panel(Duration::from_secs(60));
            setup.handle.shared.planned().unwrap();
            assert!(check(), "{what}");
        }
        setup.handle.keep_panel();
    }

    #[test]
    fn the_panel_measures_the_speakers_but_never_the_mic_until_listening_is_on() {
        use AudioSide::*;
        let setup = with_mic("au-level-off");
        assert!(!setup.handle.mic_listening(), "off by default");
        assert!(
            setup.source.levels().is_empty(),
            "nothing before the panel shows"
        );
        keep_panel_until(&setup, "speakers level", || {
            setup.source.levels() == [Output]
        });
        stays_while_shown(
            &setup,
            || setup.source.levels() == [Output],
            "the mic is not recorded while listening is off",
        );
        setup.handle.set_mic_listening(true);
        keep_panel_until(&setup, "mic level", || setup.source.levels().len() == 2);
        setup.handle.set_mic_listening(false);
        wait_until("mic stops at once", || setup.source.levels() == [Output]);
    }

    #[test]
    fn closed_device_controls_never_start_a_level_even_with_listening_on() {
        use AudioSide::*;
        let setup = with_mic("au-level-closed");
        setup.handle.set_device_controls_open(false);
        setup.handle.set_mic_listening(true);
        stays_while_shown(
            &setup,
            || setup.source.levels().is_empty() && mic_tries(&setup) == 0,
            "closed: no speakers level, no mic level, no mic prompt",
        );
        assert!(setup.handle.device_levels().is_empty());
        setup.handle.set_device_controls_open(true);
        keep_panel_until(&setup, "both levels on opening", || {
            setup.source.levels().len() == 2
        });
        assert_eq!(mic_tries(&setup), 1);
        setup.handle.set_device_controls_open(false);
        wait_until_within(
            "closing stops both at once",
            Duration::from_millis(500),
            || setup.source.levels().is_empty(),
        );
        assert!(
            setup.handle.mic_listening(),
            "closing keeps the listening choice"
        );
        stays_while_shown(
            &setup,
            || setup.source.levels().is_empty() && mic_tries(&setup) == 1,
            "still closed: nothing starts again",
        );
        setup.handle.set_device_controls_open(true);
        keep_panel_until(&setup, "the mic again on reopening", || {
            setup.source.levels() == [Output, Input]
        });
        assert_eq!(mic_tries(&setup), 2);
        assert!(setup.handle.mic_listening());
    }

    #[test]
    fn the_strips_measure_the_devices_with_closed_controls_and_the_mic_only_when_listening() {
        use AudioSide::*;
        let setup = with_mic("au-level-strips");
        setup.handle.set_device_controls_open(false);
        let keep_strips_until = |what: &str, done: &dyn Fn() -> bool| {
            renew_until(what, || setup.handle.keep_strips(), done);
        };
        keep_strips_until("speakers level in strips", &|| {
            setup.source.levels() == [Output]
        });
        assert_eq!(
            mic_tries(&setup),
            0,
            "listening is off: the mic is not recorded"
        );
        setup.handle.set_mic_listening(true);
        keep_strips_until("mic level in strips", &|| setup.source.levels().len() == 2);
        assert!(
            !setup.handle.device_controls_open(),
            "the rows' choice is kept"
        );
        keep_panel_until(&setup, "rows with closed controls", || {
            setup.source.levels().is_empty()
        });
        stays_while_shown(
            &setup,
            || setup.source.levels().is_empty(),
            "nothing starts again in rows",
        );
    }

    #[test]
    fn the_end_of_the_strips_lease_alone_stops_the_levels() {
        let setup = with_mic("au-level-strips-end");
        setup.handle.set_device_controls_open(false);
        setup.handle.set_mic_listening(true);
        let renewed = Cell::new(Instant::now());
        wait_until("both levels", || {
            renewed.set(Instant::now());
            setup.handle.keep_strips();
            drained(&setup);
            mic_tries(&setup) == 1
        });
        setup.handle.shared.hold_panel(Duration::from_secs(60));
        wait_until("levels stop while the panel still shows", || {
            setup.source.levels().is_empty()
        });
        assert!(
            renewed.get().elapsed() >= service::METER_LEASE,
            "not while the strips show"
        );
    }

    #[test]
    fn device_controls_are_closed_until_opened() {
        let setup = setup("au-controls-default");
        assert!(!setup.handle.device_controls_open());
        setup.handle.set_device_controls_open(true);
        assert!(setup.handle.device_controls_open());
        setup.handle.set_device_controls_open(false);
        assert!(!setup.handle.device_controls_open());
    }

    #[test]
    fn hiding_the_panel_stops_both_levels_within_a_second() {
        let setup = with_mic("au-level-hide");
        setup.handle.set_mic_listening(true);
        keep_panel_until(&setup, "both levels", || setup.source.levels().len() == 2);
        let meter = setup.source.level_meter(AudioSide::Output);
        meter.record(0.8, 0.8, Instant::now());
        let levels = setup.handle.device_levels();
        assert!(levels[&AudioSide::Output] > 0.0, "{levels:?}");
        assert_eq!(levels[&AudioSide::Input], 0.0, "a silent mic");
        wait_until_within("levels stop", Duration::from_millis(1200), || {
            setup.source.levels().is_empty()
        });
        assert!(setup.handle.device_levels().is_empty());
        assert!(
            setup.handle.mic_listening(),
            "the choice outlives the panel"
        );
    }

    #[test]
    fn the_media_buttons_lease_never_starts_a_device_level() {
        let setup = with_mic("au-level-media");
        setup.handle.set_mic_listening(true);
        keep_metering_until(&setup, "app meters", || !setup.source.meters().is_empty());
        for _ in 0..3 {
            setup.handle.keep_metering();
            setup.handle.shared.planned().unwrap();
            assert!(setup.source.levels().is_empty());
        }
        assert_eq!(mic_tries(&setup), 0);
        assert!(!setup.source.meters().is_empty(), "the app meters run");
    }

    #[test]
    fn a_new_default_input_restarts_the_mic_level() {
        let setup = with_mic("au-level-restart");
        setup.handle.set_mic_listening(true);
        keep_panel_until(&setup, "both levels", || setup.source.levels().len() == 2);
        let before = setup.source.level_meter(AudioSide::Input);
        setup.source.external_input(Some("usb"), Some(0.7));
        keep_panel_until(&setup, "restarted mic level", || {
            setup.source.levels().len() == 2
                && !Arc::ptr_eq(&before, &setup.source.level_meter(AudioSide::Input))
        });
        assert_eq!(setup.handle.inputs().1.as_deref(), Some("usb"));
        assert_eq!(setup.handle.device_volume(AudioSide::Input), Some(0.7));
        setup.source.external_input(None, None);
        keep_panel_until(&setup, "no input, no mic level", || {
            setup.source.levels() == [AudioSide::Output]
        });
    }

    fn set_mic_access(setup: &Setup, access: Option<TapError>) {
        setup.source.0.lock().unwrap().mic_access = access;
    }

    fn mic_tries(setup: &Setup) -> usize {
        setup.source.0.lock().unwrap().mic_tries
    }

    #[test]
    fn a_granted_prompt_starts_the_mic_level_while_the_panel_stays_open() {
        use AudioSide::*;
        let setup = with_mic("au-level-prompt");
        set_mic_access(&setup, Some(TapError::MicrophoneAccessPending));
        setup.handle.set_mic_listening(true);
        keep_panel_until(&setup, "a second try while waiting", || {
            mic_tries(&setup) >= 2
        });
        assert_eq!(
            setup.handle.level_error(Input),
            Some(TapError::MicrophoneAccessPending)
        );
        assert_eq!(setup.source.levels(), [Output]);
        set_mic_access(&setup, None);
        keep_panel_until(&setup, "the mic level after the answer", || {
            setup.source.levels().len() == 2
        });
        assert_eq!(setup.handle.level_error(Input), None);
        let tries = mic_tries(&setup);
        no_answer_poll(&setup, "running: no more tries");
        stays_while_shown(
            &setup,
            || mic_tries(&setup) == tries,
            "running: no more tries",
        );
        stays_over_lease_ends(
            &setup,
            || setup.handle.keep_panel(),
            || mic_tries(&setup),
            |tries| mic_tries(&setup) == *tries,
            "running: no more tries as the panel's lease goes on",
        );
    }

    #[test]
    fn a_denied_prompt_is_kept_for_the_notice_and_not_tried_again() {
        use AudioSide::*;
        let setup = with_mic("au-level-denied");
        set_mic_access(&setup, Some(TapError::MicrophoneAccessPending));
        setup.handle.set_mic_listening(true);
        keep_panel_until(&setup, "the prompt", || mic_tries(&setup) >= 1);
        set_mic_access(&setup, Some(TapError::NoMicrophoneAccess));
        keep_panel_until(&setup, "the answer", || {
            setup.handle.level_error(Input) == Some(TapError::NoMicrophoneAccess)
        });
        let tries = mic_tries(&setup);
        no_answer_poll(&setup, "denied: not asked again");
        stays_while_shown(
            &setup,
            || mic_tries(&setup) == tries,
            "denied: not asked again",
        );
        stays_over_lease_ends(
            &setup,
            || setup.handle.keep_panel(),
            || mic_tries(&setup),
            |tries| mic_tries(&setup) == *tries,
            "denied: not asked again as the panel's lease goes on",
        );
        setup.handle.set_mic_listening(false);
        wait_until("listening off clears the reason", || {
            setup.handle.level_error(Input).is_none()
        });
    }

    #[test]
    fn a_microphone_allowed_in_the_settings_starts_while_the_panel_stays_open() {
        use AudioSide::*;
        let setup = with_mic("au-level-allowed");
        let blocked = toolcrab_platform::Permission::Missing { can_request: false };
        set_mic_access(&setup, Some(TapError::NoMicrophoneAccess));
        setup.source.0.lock().unwrap().mic_permission = Some(blocked);
        setup.handle.set_mic_listening(true);
        keep_panel_until(&setup, "the refusal", || {
            setup.handle.level_error(Input) == Some(TapError::NoMicrophoneAccess)
        });
        set_mic_access(&setup, None);
        let tries = mic_tries(&setup);
        setup.handle.shared.hold_panel(Duration::from_secs(60));
        let permission_reads = || setup.source.0.lock().unwrap().mic_permission_reads;
        let read = permission_reads();
        wait_until("the poll reads the permission", || {
            permission_reads() > read
        });
        drained(&setup);
        assert_eq!(mic_tries(&setup), tries, "still blocked: not tried");
        setup.source.0.lock().unwrap().mic_permission =
            Some(toolcrab_platform::Permission::Granted);
        keep_panel_until(&setup, "the level after the grant", || {
            setup.source.levels().len() == 2
        });
        assert_eq!(setup.handle.level_error(Input), None, "the notice clears");
    }

    #[test]
    fn a_failed_microphone_reads_as_no_access_while_its_switches_block_it() {
        let setup = with_mic("au-level-switch");
        set_mic_access(
            &setup,
            Some(TapError::Failed {
                step: "initialize the input client",
                status: 5,
            }),
        );
        setup.source.0.lock().unwrap().mic_permission =
            Some(toolcrab_platform::Permission::Missing { can_request: false });
        setup.handle.set_mic_listening(true);
        keep_panel_until(&setup, "the reason", || {
            setup.handle.level_error(AudioSide::Input) == Some(TapError::NoMicrophoneAccess)
        });
    }

    #[test]
    fn a_failed_microphone_level_logs_its_own_error_once_whatever_the_screen_says() {
        use toolcrab_core::testing::{capture_logs, logged};
        use toolcrab_platform::Permission;
        capture_logs();
        const LINE: &str = "no Input level on the default device: ";
        const NO_ACCESS: &str = "Toolcrab is not allowed to use the microphone";
        let failed = |step| TapError::Failed {
            step,
            status: 0x8889_000A_u32 as i32,
        };
        let blocked = Permission::Missing { can_request: false };
        let in_use = failed("start the blocked test input");
        let allowed = failed("start the allowed test input");
        let fail = |name, error: &TapError, permission, told: &TapError| {
            let setup = with_mic(name);
            set_mic_access(&setup, Some(error.clone()));
            setup.source.0.lock().unwrap().mic_permission = Some(permission);
            setup.handle.set_mic_listening(true);
            keep_panel_until(&setup, "the reason", || {
                setup.handle.level_error(AudioSide::Input).as_ref() == Some(told)
            });
            drained(&setup);
        };
        let no_access = TapError::NoMicrophoneAccess;
        fail("au-level-log-blocked", &in_use, blocked, &no_access);
        fail(
            "au-level-log-allowed",
            &allowed,
            Permission::Granted,
            &allowed,
        );
        fail("au-level-log-denied", &no_access, blocked, &no_access);

        let lines = logged();
        for (step, line) in [
            (
                "start the blocked test input",
                format!("{LINE}{NO_ACCESS}; {in_use}"),
            ),
            ("start the allowed test input", format!("{LINE}{allowed}")),
        ] {
            let ours: Vec<_> = lines.iter().filter(|line| line.contains(step)).collect();
            assert_eq!(ours, [&line], "one line, with the code");
        }
        assert!(lines.contains(&format!("{LINE}{NO_ACCESS}")));
        assert!(
            !lines.contains(&format!("{LINE}{NO_ACCESS}; {NO_ACCESS}")),
            "the source's own refusal is said once"
        );
    }

    #[test]
    fn hiding_the_panel_while_waiting_ends_the_tries() {
        let setup = with_mic("au-level-wait-hide");
        set_mic_access(&setup, Some(TapError::MicrophoneAccessPending));
        setup.handle.set_mic_listening(true);
        keep_panel_until(&setup, "the prompt", || mic_tries(&setup) >= 1);
        wait_until_within(
            "hidden: no reason left",
            Duration::from_millis(1200),
            || setup.handle.level_error(AudioSide::Input).is_none(),
        );
        set_mic_access(&setup, None);
        let tries = mic_tries(&setup);
        nothing_scheduled(&setup, "hidden: no try is due");
        assert_eq!(mic_tries(&setup), tries, "hidden: nothing started");
        assert_eq!(setup.source.levels(), [] as [AudioSide; 0]);
    }

    #[test]
    fn a_device_volume_is_clamped_shown_at_once_and_refused_without_a_control() {
        use AudioSide::*;
        let setup = with_mic("au-device-volume");
        assert_eq!(setup.handle.device_volume(Output), Some(0.4));
        assert_eq!(setup.handle.set_device_volume(Input, 1.5), Ok(1.0));
        assert_eq!(setup.handle.device_volume(Input), Some(1.0));
        assert_eq!(setup.handle.set_device_volume(Output, -0.2), Ok(0.0));
        assert_eq!(setup.handle.set_device_volume(Output, 0.45), Ok(0.45));
        assert!(setup.handle.set_device_volume(Output, f32::NAN).is_err());
        wait_until("volume calls", || {
            setup.source.0.lock().unwrap().volume_calls.len() == 3
        });
        assert_eq!(
            setup.source.0.lock().unwrap().volume_calls,
            [(Input, 1.0), (Output, 0.0), (Output, 0.45)]
        );
        assert!(
            setup.source.mute_calls().is_empty(),
            "0 % on a device without a mute control only sets the volume"
        );
        setup.source.external_input(Some("mic"), None);
        wait_until("no input volume", || {
            setup.handle.device_volume(Input).is_none()
        });
        assert!(setup.handle.set_device_volume(Input, 0.5).is_err());
    }

    #[test]
    fn a_refused_device_volume_shows_the_device_volume_again() {
        use AudioSide::*;
        let setup = with_mic("au-device-volume-refused");
        setup.source.0.lock().unwrap().volume_fails = true;
        assert_eq!(setup.handle.set_device_volume(Output, 0.1), Ok(0.1));
        wait_until("the server's volume again", || {
            setup.handle.device_volume(Output) == Some(0.4)
        });
        assert_eq!(setup.source.0.lock().unwrap().volume_calls, [(Output, 0.1)]);
        setup.source.0.lock().unwrap().volume_fails = false;
        assert_eq!(setup.handle.set_device_volume(Output, 0.1), Ok(0.1));
        wait_until("second call", || {
            setup.source.0.lock().unwrap().volume_calls.len() == 2
        });
        assert_eq!(
            setup.handle.device_volume(Output),
            Some(0.1),
            "kept when it worked"
        );
    }

    #[test]
    fn the_default_input_is_chosen_from_the_listed_inputs_only() {
        let setup = with_mic("au-set-input");
        let (inputs, default) = setup.handle.inputs();
        assert_eq!(inputs.len(), 2);
        assert_eq!(default.as_deref(), Some("mic"));
        assert_eq!(setup.handle.set_default_input("usb"), Ok(()));
        assert_eq!(setup.handle.set_default_input("built-in mic"), Ok(()));
        assert!(
            setup.handle.set_default_input("speakers").is_err(),
            "an output"
        );
        assert!(setup.handle.set_default_input("").is_err());
        wait_until("input calls", || {
            setup.source.0.lock().unwrap().input_calls.len() == 2
        });
        assert_eq!(setup.source.0.lock().unwrap().input_calls, ["usb", "mic"]);
    }

    const BROWSER: &[u32] = &[101, 102];

    /// A ramp long enough that polling lands mid-way even on a slow, busy machine.
    const SEEN_RAMP: Duration = Duration::from_millis(1500);

    /// A setup that follows a ducking whose only holder is the returned one, its ramps taking
    /// `fall` and `rise` in full.
    fn ducking_setup(name: &str, fall: Duration, rise: Duration) -> (Setup, DuckHold) {
        let ducking = Ducking::default();
        let feature = AudioFeature::default().with_ducking(ducking.clone());
        feature.shared.set_duck_lengths(fall, rise);
        (setup_of(name, feature), ducking.holder())
    }

    /// `ducking_setup` whose ramps jump at once, started with the browser playing.
    fn ducked_at_once(name: &str) -> (Setup, DuckHold) {
        let (mut setup, ducking) = ducking_setup(name, Duration::ZERO, Duration::ZERO);
        started(&mut setup);
        (setup, ducking)
    }

    /// The gain (rounded) of the volume tap on `pids`, if there is one.
    fn gain_on(setup: &Setup, pids: &[u32]) -> Option<f32> {
        let taps = setup.source.taps();
        taps.into_iter()
            .find(|(on, _)| on == pids)
            .map(|(_, gain)| gain)
    }

    fn set_volume(setup: &mut Setup, app: &str, volume: u16) {
        run(
            &mut setup.registry,
            SET,
            json!({ "app": app, "volume": volume }),
        )
        .unwrap();
    }

    fn saved_volume(setup: &Setup, key: &str) -> Option<u64> {
        saved_file(&setup.dir)?["apps"][key]["volume"].as_u64()
    }

    #[test]
    fn a_duck_lowers_playing_and_tapped_apps_and_the_release_gives_back_exact_gains() {
        let (mut setup, ducking) = ducked_at_once("au-duck-basic");
        set_volume(&mut setup, "Music", 50);
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)]);
        assert!(!setup.handle.ducked());
        ducking.set(Some(0.2));
        wait_until("the playing browser lowered", || {
            gain_on(&setup, BROWSER) == Some(0.04)
        });
        assert_eq!(gain_on(&setup, &[200]), Some(0.01));
        assert_eq!(
            setup.source.relative_on(BROWSER),
            Some(true),
            "a duck tap scales the app's own volume"
        );
        assert_eq!(
            setup.source.relative_on(&[200]),
            Some(false),
            "a user tap sets it"
        );
        assert!(
            gain_on(&setup, &[520]).is_none(),
            "a call app is never lowered while not allowed"
        );
        assert!(setup.handle.ducked());
        assert_eq!(app_named(&setup, "com.apple.Music").volume, 50);
        assert_eq!(app_named(&setup, "com.example.Browser").volume, 100);
        assert_eq!(
            app_named(&setup, "com.example.Browser").reason,
            None,
            "a duck tap is no change of the user's"
        );
        assert_eq!(setup.handle.saved_count(), 1);
        ducking.set(None);
        wait_until("the duck tap gone", || gain_on(&setup, BROWSER).is_none());
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)], "exactly as set");
        wait_until("no longer ducked", || !setup.handle.ducked());
        assert_eq!(saved_volume(&setup, "com.apple.Music"), Some(50));
        assert_eq!(saved_volume(&setup, "com.example.Browser"), None);
    }

    #[test]
    fn a_duck_leaves_an_app_that_plays_to_another_device_itself_where_it_plays() {
        let (mut setup, ducking) = ducked_at_once("au-duck-elsewhere");
        set_volume(&mut setup, "Music", 50);
        let own = [(101, "hdmi"), (102, "speakers"), (200, "hdmi")];
        setup.source.0.lock().unwrap().own_outputs =
            own.map(|(pid, uid)| (pid, uid.to_string())).into();
        ducking.set(Some(0.2));
        wait_until("the user tap lowered", || {
            gain_on(&setup, &[200]) == Some(0.01)
        });
        drained(&setup);
        assert!(
            gain_on(&setup, BROWSER).is_none(),
            "a helper plays to HDMI: no duck tap moves it to the speakers"
        );
        assert_eq!(
            setup.source.started(),
            [vec![200]],
            "only the user's own tap"
        );
        setup.source.0.lock().unwrap().own_outputs.clear();
        setup.source.emit(scene(), Some("speakers"));
        wait_until("back on the speakers: lowered", || {
            gain_on(&setup, BROWSER) == Some(0.04)
        });
    }

    #[test]
    fn a_slider_moved_mid_duck_is_lowered_now_and_exact_after() {
        let (mut setup, ducking) = ducked_at_once("au-duck-slider");
        ducking.set(Some(0.5));
        wait_until("lowered", || gain_on(&setup, BROWSER) == Some(0.25));
        set_volume(&mut setup, "Browser", 80);
        assert_eq!(gain_on(&setup, BROWSER), Some(0.16));
        assert_eq!(
            setup.source.relative_on(BROWSER),
            Some(false),
            "now a user tap"
        );
        assert_eq!(setup.source.started().len(), 1, "the duck tap is kept");
        assert_eq!(app_named(&setup, "com.example.Browser").volume, 80);
        assert_eq!(saved_volume(&setup, "com.example.Browser"), Some(80));
        ducking.set(None);
        wait_until("back", || gain_on(&setup, BROWSER) == Some(0.64));
        wait_until("no longer ducked", || !setup.handle.ducked());
        drained(&setup);
        assert_eq!(gain_on(&setup, BROWSER), Some(0.64), "a user tap stays");
        assert_eq!(saved_volume(&setup, "com.example.Browser"), Some(80));
    }

    #[test]
    fn a_reset_mid_duck_keeps_the_tap_until_the_duck_ends() {
        let (mut setup, ducking) = ducked_at_once("au-duck-reset");
        set_volume(&mut setup, "Browser", 80);
        ducking.set(Some(0.5));
        wait_until("lowered", || gain_on(&setup, BROWSER) == Some(0.16));
        setup.handle.reset(Some("com.example.Browser")).unwrap();
        wait_until("at 100 % × 0.5", || gain_on(&setup, BROWSER) == Some(0.25));
        assert_eq!(
            setup.source.relative_on(BROWSER),
            Some(true),
            "back to the app's own volume, lowered"
        );
        drained(&setup);
        assert_eq!(gain_on(&setup, BROWSER), Some(0.25), "still lowered");
        assert_eq!(setup.source.started().len(), 1);
        ducking.set(None);
        wait_until("the tap gone", || gain_on(&setup, BROWSER).is_none());
    }

    #[test]
    fn an_app_that_starts_playing_mid_duck_starts_lowered() {
        let (setup, ducking) = ducked_at_once("au-duck-new");
        ducking.set(Some(0.3));
        wait_until("browser", || gain_on(&setup, BROWSER) == Some(0.09));
        assert!(gain_on(&setup, &[200]).is_none(), "Music is silent");
        let before = setup.source.started().len();
        setup.source.emit(loud_scene(), Some("speakers"));
        wait_until("music", || gain_on(&setup, &[200]).is_some());
        let started = setup.source.0.lock().unwrap().started.clone();
        assert_eq!(started[before..], [vec![200]], "started once, already low");
        assert_eq!(gain_on(&setup, &[200]), Some(0.09));
        assert!(gain_on(&setup, &[520]).is_none(), "Zoom plays untouched");
    }

    #[test]
    fn an_app_that_starts_playing_after_the_fall_fades_down_from_its_own_volume() {
        let (mut setup, ducking) = ducking_setup("au-duck-join", SEEN_RAMP, SEEN_RAMP);
        started(&mut setup);
        ducking.set(Some(0.3));
        wait_until("browser", || gain_on(&setup, BROWSER) == Some(0.09));
        let first = Arc::new(Mutex::new(None));
        let (seen, source) = (first.clone(), setup.source.clone());
        setup.source.0.lock().unwrap().on_start = Some(Box::new(move || {
            *seen.lock().unwrap() = source.taps().last().cloned();
        }));
        setup.source.emit(loud_scene(), Some("speakers"));
        let between = std::cell::Cell::new(false);
        wait_until("music lowered", || {
            let Some(gain) = gain_on(&setup, &[200]) else {
                return false;
            };
            between.set(between.get() || (gain > 0.09 && gain < 0.9));
            gain == 0.09
        });
        assert_eq!(
            *first.lock().unwrap(),
            Some((vec![200], 1.0)),
            "starts at its own volume"
        );
        assert!(between.get(), "a fade, not a jump");
        assert_eq!(gain_on(&setup, BROWSER), Some(0.09), "the others stay");
    }

    #[test]
    fn a_duck_tap_made_again_on_a_new_device_starts_lowered() {
        let (setup, ducking) = ducked_at_once("au-duck-rebuild");
        ducking.set(Some(0.2));
        wait_until("lowered", || gain_on(&setup, BROWSER) == Some(0.04));
        let first = Arc::new(Mutex::new(None));
        let (seen, source) = (first.clone(), setup.source.clone());
        setup.source.0.lock().unwrap().on_start = Some(Box::new(move || {
            let gain = source.taps().last().map(|(_, gain)| *gain);
            *seen.lock().unwrap() = gain;
        }));
        setup.source.emit(scene(), Some("headphones"));
        wait_until("made again", || first.lock().unwrap().is_some());
        assert_eq!(*first.lock().unwrap(), Some(0.04), "no loud moment");
        assert_eq!(
            setup.source.tap_outputs(),
            [(BROWSER.to_vec(), "headphones".to_string())]
        );
        assert_eq!(gain_on(&setup, BROWSER), Some(0.04));
    }

    #[test]
    fn the_fall_starts_once_the_new_taps_run() {
        let short = Duration::from_millis(50);
        let (mut setup, ducking) = ducking_setup("au-duck-slow", short, short);
        started(&mut setup);
        set_volume(&mut setup, "Music", 50);
        let (enter, entered) = std::sync::mpsc::channel();
        let (permit, permitted) = std::sync::mpsc::channel();
        setup.source.0.lock().unwrap().on_start = Some(Box::new(move || {
            enter.send(()).unwrap();
            let _ = permitted.recv();
        }));
        ducking.set(Some(0.2));
        entered
            .recv_timeout(Duration::from_secs(10))
            .expect("the browser tap starts");
        let ramp = || setup.handle.shared.duck_ramp().unwrap();
        assert!(ramp().waiting, "no fall while the tap starts");
        assert_eq!(
            setup.source.taps(),
            [(vec![200], 0.25), (BROWSER.to_vec(), 1.0)],
            "nothing moved meanwhile"
        );
        let made_at = Instant::now();
        permit.send(()).unwrap();
        wait_until("the fall begun", || !ramp().waiting);
        assert!(
            ramp().start >= made_at,
            "from the top, not {:?} into the fall",
            made_at.duration_since(ramp().start)
        );
        wait_until("lowered", || gain_on(&setup, &[200]) == Some(0.01));
    }

    #[test]
    fn a_failed_duck_tap_shows_no_error_and_is_retried_by_itself() {
        let (setup, ducking) = ducked_at_once("au-duck-fail");
        setup.source.fail_taps(Some(TapError::Refused {
            step: "create the tap",
            status: 7,
        }));
        ducking.set(Some(0.2));
        wait_until("tried", || !setup.source.started().is_empty());
        drained(&setup);
        let browser = app_named(&setup, "com.example.Browser");
        assert_eq!((browser.reason, browser.tap_error), (None, None));
        assert!(!audio_capture_refused(&setup));
        setup.source.fail_taps(None);
        wait_until("retried after its backoff", || {
            gain_on(&setup, BROWSER) == Some(0.04)
        });
    }

    fn audio_capture_refused(setup: &Setup) -> bool {
        crate::ui::logic::permission_refused(&setup.handle.apps())
    }

    #[test]
    fn level_0_silences_and_a_new_level_mid_duck_moves_there() {
        let (setup, ducking) = ducked_at_once("au-duck-levels");
        ducking.set(Some(0.0));
        wait_until("silent", || gain_on(&setup, BROWSER) == Some(0.0));
        ducking.set(Some(0.2));
        wait_until("0.2", || gain_on(&setup, BROWSER) == Some(0.04));
        ducking.set(Some(0.5));
        wait_until("0.5", || gain_on(&setup, BROWSER) == Some(0.25));
        assert_eq!(setup.source.started().len(), 1, "one tap throughout");
    }

    #[test]
    fn a_quick_start_stop_start_ends_lowered() {
        for (fall, rise) in [
            (Duration::ZERO, Duration::ZERO),
            (service::FALL, service::RISE),
        ] {
            let (mut setup, ducking) = ducking_setup("au-duck-flip", fall, rise);
            started(&mut setup);
            ducking.set(Some(0.2));
            ducking.set(None);
            ducking.set(Some(0.2));
            wait_until("lowered", || gain_on(&setup, BROWSER) == Some(0.04));
            assert!(setup.handle.ducked());
            ducking.set(None);
            ducking.set(Some(0.2));
            ducking.set(None);
            wait_until("back", || gain_on(&setup, BROWSER).is_none());
            wait_until("not ducked", || !setup.handle.ducked());
        }
    }

    #[test]
    fn a_service_started_mid_recording_ducks_at_once() {
        let (mut setup, ducking) = ducking_setup("au-duck-late", Duration::ZERO, Duration::ZERO);
        ducking.set(Some(0.2));
        started(&mut setup);
        wait_until("lowered", || gain_on(&setup, BROWSER) == Some(0.04));
    }

    #[test]
    fn stopping_mid_duck_drops_the_taps_and_a_start_follows_the_level_held_then() {
        let (mut setup, ducking) = ducked_at_once("au-duck-stop");
        ducking.set(Some(0.2));
        wait_until("lowered", || gain_on(&setup, BROWSER) == Some(0.04));
        setup.registry.sync(&|_| false);
        assert!(setup.source.taps().is_empty(), "the sound comes back");
        assert!(!setup.handle.ducked());
        started(&mut setup);
        wait_until("lowered again", || gain_on(&setup, BROWSER) == Some(0.04));
        setup.registry.sync(&|_| false);
        ducking.set(None);
        started(&mut setup);
        drained(&setup);
        assert!(setup.source.taps().is_empty());
        assert!(!setup.handle.ducked());
    }

    #[test]
    fn without_a_held_level_nothing_changes() {
        let (mut setup, ducking) = ducked_at_once("au-duck-none");
        ducking.set(None);
        set_volume(&mut setup, "Music", 50);
        drained(&setup);
        assert_eq!(setup.source.taps(), [(vec![200], 0.25)]);
        assert!(!setup.handle.ducked());
    }

    #[test]
    fn allowed_call_apps_are_lowered_from_their_own_volume_and_given_back() {
        let (mut setup, ducking) = ducked_at_once("au-duck-call");
        setup.handle.set_call_apps_allowed(true);
        set_volume(&mut setup, "zoom.us", 50);
        assert_eq!(gain_on(&setup, &[520]), Some(0.25));
        ducking.set(Some(0.2));
        wait_until("browser", || gain_on(&setup, BROWSER) == Some(0.04));
        wait_until("zoom at 50 % × 0.2", || {
            gain_on(&setup, &[520]) == Some(0.01)
        });
        assert_eq!(app_named(&setup, "us.zoom.xos").volume, 50);

        setup.handle.set_call_apps_allowed(false);
        wait_until("the zoom tap released", || {
            gain_on(&setup, &[520]).is_none()
        });
        drained(&setup);
        assert_eq!(gain_on(&setup, BROWSER), Some(0.04), "the others stay low");

        setup.handle.set_call_apps_allowed(true);
        wait_until("zoom lowered again", || {
            gain_on(&setup, &[520]) == Some(0.01)
        });
        ducking.set(None);
        wait_until("zoom given back", || gain_on(&setup, &[520]) == Some(0.25));
        wait_until("the duck tap gone", || gain_on(&setup, BROWSER).is_none());
        assert_eq!(saved_volume(&setup, "us.zoom.xos"), Some(50));
    }

    #[test]
    fn a_playing_call_app_gets_a_duck_tap_only_while_allowed() {
        let (setup, ducking) = ducked_at_once("au-duck-call-playing");
        setup.source.emit(loud_scene(), Some("speakers"));
        ducking.set(Some(0.2));
        wait_until("music", || gain_on(&setup, &[200]) == Some(0.04));
        drained(&setup);
        assert!(gain_on(&setup, &[520]).is_none(), "not allowed: no tap");

        setup.handle.set_call_apps_allowed(true);
        wait_until("zoom lowered", || gain_on(&setup, &[520]) == Some(0.04));
        assert_eq!(
            setup.source.relative_on(&[520]),
            Some(true),
            "it keeps its own volume, lowered"
        );
        assert_eq!(app_named(&setup, "us.zoom.xos").reason, None);
        ducking.set(None);
        wait_until("the zoom tap gone", || gain_on(&setup, &[520]).is_none());
        assert_eq!(setup.handle.saved_count(), 0, "nothing saved");
    }

    #[test]
    fn the_fall_and_the_rise_pass_through_the_levels_between() {
        let (mut setup, ducking) = ducking_setup("au-duck-ramp", SEEN_RAMP, SEEN_RAMP);
        started(&mut setup);
        set_volume(&mut setup, "Music", 50);
        let seen = |done: &dyn Fn(f32) -> bool| {
            let between = std::cell::Cell::new(false);
            wait_until("the ramp's end", || {
                let gain = gain_on(&setup, &[200]).unwrap();
                between.set(between.get() || (gain > 0.01 && gain < 0.25));
                done(gain)
            });
            between.get()
        };
        ducking.set(Some(0.2));
        assert!(seen(&|gain| gain == 0.01), "a fall, not a jump");
        ducking.set(None);
        assert!(seen(&|gain| gain == 0.25), "a rise, not a jump");
        wait_until("not ducked", || !setup.handle.ducked());
        wait_until("the duck tap gone", || gain_on(&setup, BROWSER).is_none());
    }

    #[test]
    fn a_tap_starts_at_the_setting_of_that_moment_not_at_the_planned_one() {
        for (planned_at, now, first_gain, relative) in
            [(100, 50, 0.25, false), (200, 100, 1.0, true)]
        {
            let what = format!("{planned_at} to {now} %");
            let mut setup = setup(&format!("au-stale-gain-{planned_at}"));
            started(&mut setup);
            let rock = EqPreset::Rock.into();
            setup
                .handle
                .set_equalizer("com.example.Browser", rock)
                .unwrap();
            set_volume(&mut setup, "Browser", planned_at);
            set_volume(&mut setup, "Music", 50);
            planned(&setup);
            setup.source.0.lock().unwrap().started_relative.clear();

            let first = Arc::new(Mutex::new(None));
            let (seen, source, handle) =
                (first.clone(), setup.source.clone(), setup.handle.clone());
            setup.source.0.lock().unwrap().on_start = Some(Box::new(move || {
                handle.set_volume("com.example.Browser", now).unwrap();
                let taps = source.clone();
                source.0.lock().unwrap().on_start = Some(Box::new(move || {
                    *seen.lock().unwrap() = taps.taps().last().cloned();
                }));
            }));
            setup.source.emit(scene(), Some("headphones"));
            wait_until("both made again", || first.lock().unwrap().is_some());
            planned(&setup);
            assert_eq!(
                *first.lock().unwrap(),
                Some((BROWSER.to_vec(), first_gain)),
                "{what}"
            );
            let started_relative = setup.source.0.lock().unwrap().started_relative.clone();
            assert_eq!(started_relative == [BROWSER.to_vec()], relative, "{what}");
        }
    }

    #[test]
    fn a_starved_duck_tap_that_cannot_be_rebuilt_is_retried_without_an_error() {
        let (setup, ducking) = ducked_at_once("au-duck-starved");
        ducking.set(Some(0.2));
        wait_until("lowered", || gain_on(&setup, BROWSER) == Some(0.04));
        let starts = || setup.source.started_at(BROWSER).len();
        assert_eq!(starts(), 1);

        setup.source.fail_taps(Some(TapError::NoOutputDevice));
        starve(&setup.source.tap_meter(BROWSER));
        wait_until("a rebuild tried", || starts() == 2);
        planned(&setup);
        assert_eq!(gain_on(&setup, BROWSER), None, "the starved tap is gone");
        assert_eq!(
            app_named(&setup, "com.example.Browser").tap_error,
            None,
            "the user changed nothing"
        );

        setup.source.fail_taps(None);
        wait_until("lowered again", || gain_on(&setup, BROWSER) == Some(0.04));
        assert_eq!(setup.source.relative_on(BROWSER), Some(true));
    }

    #[test]
    fn a_starved_tap_that_ducks_an_equalized_app_shows_its_error() {
        let (setup, ducking) = ducked_at_once("au-duck-eq-starved");
        setup
            .handle
            .set_equalizer("com.example.Browser", EqPreset::Rock.into())
            .unwrap();
        ducking.set(Some(0.2));
        wait_until("lowered", || gain_on(&setup, BROWSER) == Some(0.04));
        assert_eq!(
            setup.source.relative_on(BROWSER),
            Some(true),
            "as a tap that only ducks"
        );
        let starts = setup.source.started_at(BROWSER).len();

        setup.source.fail_taps(Some(TapError::NoOutputDevice));
        starve(&setup.source.tap_meter(BROWSER));
        wait_until("a rebuild tried", || {
            setup.source.started_at(BROWSER).len() > starts
        });
        planned(&setup);
        assert_eq!(
            app_named(&setup, "com.example.Browser").tap_error,
            Some(TapError::NoOutputDevice),
            "the user's curve is lost"
        );
    }

    #[test]
    fn a_routed_app_starts_absolute_and_an_unrouted_one_relative_with_a_curve_or_without() {
        let (mut setup, ducking) =
            ducking_setup("au-route-relative", Duration::ZERO, Duration::ZERO);
        setup.source.0.lock().unwrap().outputs =
            vec![device("speakers", "Speakers"), device("desk", "Desk")];
        started(&mut setup);
        let key = "com.example.Browser";
        let relative_after = |uid: Option<&str>| {
            setup.source.0.lock().unwrap().started_relative.clear();
            setup.handle.set_app_output(key, uid).unwrap();
            let output = uid.unwrap_or("speakers").to_string();
            wait_until("a tap there", || {
                setup.source.tap_outputs() == [(BROWSER.to_vec(), output.clone())]
            });
            planned(&setup);
            let relative = setup.source.0.lock().unwrap().started_relative.clone();
            relative == [BROWSER.to_vec()]
        };

        setup
            .handle
            .set_equalizer(key, EqPreset::Rock.into())
            .unwrap();
        planned(&setup);
        assert!(!relative_after(Some("desk")), "routed, a curve");
        assert!(relative_after(None), "not routed, a curve");

        setup
            .handle
            .set_equalizer(key, EqPreset::Flat.into())
            .unwrap();
        planned(&setup);
        assert!(!relative_after(Some("desk")), "routed, flat");
        ducking.set(Some(0.2));
        wait_until("lowered", || gain_on(&setup, BROWSER) == Some(0.04));
        assert!(relative_after(None), "not routed, flat");
        assert!(!relative_after(Some("desk")), "routed, flat and ducked");
    }

    #[test]
    fn an_equalizer_that_cannot_play_says_why_at_the_app_at_any_volume() {
        use crate::service::Lost;
        use toolcrab_platform::BoostProblem;
        const MUSIC: &str = "com.apple.Music";
        let mut setup = saved_setup("au-eq-problem", ROCK_MASTER, native_boost());
        started(&mut setup);
        let handle = setup.handle.clone();
        let refused = || {
            drained(&setup);
            if gain_on(&setup, &[200]).is_some() {
                let meter = setup.source.tap_meter_on(&[200]);
                meter.set_boost_problem(Some(BoostProblem::Helper));
            }
            let app = music(&setup);
            assert_eq!(app.reason.is_some(), app.boost_problem.is_some());
            app.boost_problem.map(|problem| problem.lost)
        };

        handle.set_volume(MUSIC, 80).unwrap();
        assert_eq!(refused(), None, "flat at 80 %");
        handle.set_equalizer(MUSIC, EqPreset::Jazz.into()).unwrap();
        for volume in [80, 100, 101] {
            handle.set_volume(MUSIC, volume).unwrap();
            assert_eq!(refused(), Some(Lost::Equalizer), "a curve at {volume} %");
        }
        handle.set_equalizer(MUSIC, EqPreset::Flat.into()).unwrap();
        handle.set_volume(MUSIC, 150).unwrap();
        assert_eq!(refused(), Some(Lost::Boost), "150 % without a curve");
        handle.set_volume(MUSIC, 80).unwrap();
        assert_eq!(refused(), None, "the old problem does not stick");
        let own = points(&[(500.0, 4.0)]);
        handle.set_equalizer_points(MUSIC, own).unwrap();
        assert_eq!(refused(), Some(Lost::Equalizer), "own points");

        handle.follow_master_equalizer(MUSIC).unwrap();
        assert_eq!(refused(), None, "it follows a master that is off");
        handle.set_master_equalizer_on(true);
        assert_eq!(refused(), Some(Lost::Equalizer), "the master's curve");
        for other in handle.apps().iter().filter(|app| app.name != "Music") {
            assert_eq!(other.boost_problem, None, "{}", other.name);
        }
        handle.set_muted(MUSIC, true).unwrap();
        assert_eq!(refused(), None, "muted");
        handle.set_muted(MUSIC, false).unwrap();
        assert_eq!(refused(), Some(Lost::Equalizer));

        let listed = run(&mut setup.registry, LIST, json!({})).unwrap();
        let apps = listed.as_array().unwrap();
        let row = apps.iter().find(|app| app["name"] == "Music").unwrap();
        assert_eq!(
            row["reason"],
            "its equalizer cannot play: its sound comes from a helper process"
        );
    }

    #[test]
    fn where_a_refused_equalizer_is_a_tap_error_only_that_error_shows() {
        let mut setup = setup("au-eq-tap-error");
        started(&mut setup);
        let handle = setup.handle.clone();
        let rock = EqPreset::Rock.into();
        handle.set_equalizer("com.apple.Music", rock).unwrap();
        drained(&setup);
        assert!(gain_on(&setup, &[200]).is_some());
        let app = music(&setup);
        assert_eq!((app.boost_problem, app.reason), (None, None), "it plays");

        handle.reset(Some("com.apple.Music")).unwrap();
        wait_until("no tap", || gain_on(&setup, &[200]).is_none());
        let error = TapError::Refused {
            step: "create the tap",
            status: 1,
        };
        setup.source.fail_taps(Some(error.clone()));
        handle.set_equalizer("com.apple.Music", rock).unwrap();
        wait_until("failure", || music(&setup).tap_error.is_some());
        let app = music(&setup);
        assert_eq!(app.boost_problem, None);
        assert_eq!(app.reason, Some(error.to_string()));
    }

    mod equalizer_presets {
        use super::*;
        use crate::service::{MAX_PRESETS, PresetError, PresetSaved, SavedCurve, SourceNote};
        use toolcrab_platform::equalizer::EqCurve;

        const BROWSER_KEY: &str = "com.example.Browser";
        const DAEMON_KEY: &str = "com.example.daemon";
        const NIGHT: SavedCurve = SavedCurve::Bands([-3, 4, 0, 0, 0, 12, -12, 0, 1, 2]);
        const LOUD: SavedCurve = SavedCurve::Bands([6; BANDS]);
        const CALM: SavedCurve = SavedCurve::Bands([0; BANDS]);

        fn desk() -> SavedCurve {
            SavedCurve::Points(points(&[(100.0, 3.0), (2500.0, -4.5)]))
        }

        /// Started, the master on and flat.
        fn running(name: &str) -> Setup {
            let mut setup = setup(name);
            setup.handle.set_master_equalizer_on(true);
            started(&mut setup);
            setup
        }

        /// Saves `curve` as `name`; nothing plays it yet.
        fn preset(setup: &Setup, name: &str, curve: SavedCurve) -> Preset {
            let shared = &setup.handle.shared;
            shared
                .save_preset(name, PresetSource::Curve(curve), &[], Apply::Wait)
                .unwrap()
                .preset
        }

        fn choice(preset: &Preset) -> EqChoice {
            preset.saved().into()
        }

        /// Each live tap's pids with its curve, in the order of the pids. Asks for no plan of its
        /// own, which would hide a missing one.
        fn tap_curves(setup: &Setup) -> Vec<(Vec<u32>, EqCurve)> {
            drained(setup);
            let taps = setup.source.tap_equalizers();
            let mut taps: Vec<_> = taps.into_iter().map(|tap| (tap.0, tap.2)).collect();
            taps.sort_by(|a, b| a.0.cmp(&b.0));
            taps
        }

        fn tap(pids: &[u32], curve: SavedCurve) -> (Vec<u32>, EqCurve) {
            (pids.to_vec(), curve.curve())
        }

        /// All that a refused change must leave alone, in the service and in the file.
        fn state(setup: &Setup) -> impl PartialEq + std::fmt::Debug + use<> {
            let handle = &setup.handle;
            let saved = saved_file(&setup.dir);
            let kept = [MUSIC, BROWSER_KEY].map(|app| kept_setting(handle, app));
            (
                handle.preset_uses(),
                handle.master_equalizer(),
                kept,
                tap_curves(setup),
                saved,
            )
        }

        /// The file as a new start reads it is what the service holds, and it was never broken.
        fn file_is_current(setup: &Setup) {
            let store = VolumeStore::new(setup.dir.path().to_path_buf());
            let saved = store.load_all().unwrap();
            let presets = setup.handle.presets();
            assert_eq!(saved.presets.list(), presets.list());
            assert_eq!(saved.master_equalizer, setup.handle.master_equalizer());
            for app in [MUSIC, BROWSER_KEY] {
                let file = saved.apps.get(app).copied().unwrap_or_default();
                assert_eq!(file, kept_setting(&setup.handle, app), "{app}");
            }
            assert!(!setup.dir.path().join("volumes.json.broken").exists());
        }

        #[test]
        fn presets_and_who_plays_them_survive_a_restart() {
            let setup = running("au-presets-restart");
            let shared = setup.handle.shared.clone();
            let gone = preset(&setup, "Gone", LOUD);
            let night = preset(&setup, "Night", NIGHT);
            let desk = preset(&setup, "Desk", desk());
            shared.delete_preset(gone.id, Apply::Wait).unwrap();
            setup.handle.set_equalizer(MUSIC, choice(&night)).unwrap();
            let master = |eq: EqSetting| eq.with_choice(desk.saved());
            shared.set_master_equalizer(master, Apply::Wait).unwrap();
            file_is_current(&setup);
            let expected = [
                PresetUse {
                    preset: night,
                    apps: vec![MUSIC.into()],
                    master: false,
                },
                PresetUse {
                    preset: desk.clone(),
                    apps: vec![],
                    master: true,
                },
            ];
            assert_eq!(setup.handle.preset_uses(), expected);
            let taps = tap_curves(&setup);

            let file = saved_file(&setup.dir).unwrap().to_string();
            drop(setup);
            let mut again = saved_setup("au-presets-restarted", &file, native_boost());
            again.handle.set_master_equalizer_on(true);
            started(&mut again);
            assert_eq!(again.handle.preset_uses(), expected);
            assert_eq!(tap_curves(&again), taps);
            let more = preset(&again, "More", LOUD);
            assert!(more.id > desk.id, "a new id after a restart");
            assert_eq!(again.handle.presets().list().len(), 3);
            file_is_current(&again);
        }

        #[test]
        fn a_deleted_presets_id_stays_unused_after_the_module_is_off_and_on() {
            let mut setup = running("au-presets-off-on");
            let night = preset(&setup, "Night", NIGHT);
            let desk = preset(&setup, "Desk", desk());
            assert_eq!((night.id, desk.id), (1, 2));
            setup.handle.delete_preset(desk.id).unwrap();
            setup.registry.sync(&|_| false);
            started(&mut setup);
            assert_eq!(setup.handle.presets().list(), std::slice::from_ref(&night));
            assert_eq!(preset(&setup, "Loud", LOUD).id, 3);
            file_is_current(&setup);

            setup.registry.sync(&|_| false);
            let far = r#"{"version":1,"apps":{},"equalizer_presets":[{"id":9,"name":"Far","points":[]}]}"#;
            std::fs::write(setup.dir.path().join("volumes.json"), far).unwrap();
            started(&mut setup);
            let more = preset(&setup, "More", LOUD);
            assert_eq!(more.id, 10, "above a higher id of the file too");
        }

        #[test]
        fn an_app_plays_the_preset_saved_from_it_and_keeps_its_own_curves() {
            let setup = running("au-presets-save-app");
            let handle = &setup.handle;
            let own_points = points(&[(300.0, 5.0)]);
            handle.set_equalizer_points(MUSIC, own_points).unwrap();
            handle.set_equalizer_bands(MUSIC, &[2; BANDS]).unwrap();
            handle.set_equalizer(MUSIC, EqPreset::Rock.into()).unwrap();
            planned(&setup);
            let starts = setup.source.started().len();

            let source = PresetSource::App("Music");
            let rock = handle.save_preset("  My   rock ", source, &[]).unwrap();
            assert_eq!(rock.name, "My rock");
            assert_eq!(rock.curve, SavedCurve::Bands(rounded(EqPreset::Rock)));
            let kept = kept_setting(handle, MUSIC);
            assert_eq!(kept.equalizer, Some(choice(&rock)));
            assert_eq!(kept.equalizer_custom, [2; BANDS]);
            assert_eq!(kept.equalizer_points, own_points);
            assert_eq!(tap_curves(&setup), [tap(&[200], rock.curve)]);
            assert_eq!(setup.source.started().len(), starts, "the same tap");

            handle.set_equalizer(MUSIC, EqChoice::Points).unwrap();
            let drawn = handle.save_preset("Drawn", source, &[]).unwrap();
            assert_eq!(drawn.curve, SavedCurve::Points(own_points));
            wait_until("saved a moment later", || {
                saved_file(&setup.dir)
                    .is_some_and(|file| file["equalizer_presets"][1]["name"] == "Drawn")
            });
            file_is_current(&setup);
        }

        #[test]
        fn a_follower_saves_the_masters_curve_as_its_own_and_the_master_saves_its() {
            let setup = running("au-presets-save-follower");
            let handle = &setup.handle;
            let drawn = points(&[(300.0, 5.0)]);
            handle.set_master_equalizer_bands(&[1; BANDS]).unwrap();
            handle.set_master_equalizer_points(drawn).unwrap();
            let taken = handle.save_preset("From app", PresetSource::App(MUSIC), &[]);
            let taken = taken.unwrap();
            assert_eq!(taken.curve, SavedCurve::Points(drawn));
            assert_eq!(music(&setup).equalizer_own, Some(choice(&taken)));
            assert_eq!(handle.kept_equalizer_points(MUSIC), EqPoints::default());
            assert_eq!(handle.master_equalizer().choice, EqChoice::Points);

            let master = handle.save_preset("Master", PresetSource::Master, &[]);
            let master = master.unwrap();
            assert_eq!(master.curve, SavedCurve::Points(drawn));
            let now = handle.master_equalizer();
            assert_eq!(now.choice, choice(&master));
            assert_eq!((now.custom, now.points), ([1; BANDS], drawn));
            assert_eq!(browser(&setup).equalizer, choice(&master));
        }

        #[test]
        fn a_replaced_preset_changes_at_once_in_every_app_and_the_master_that_plays_it() {
            let setup = running("au-presets-replace");
            let handle = &setup.handle;
            let night = preset(&setup, "Night", NIGHT);
            let other = preset(&setup, "Other", NIGHT);
            handle.set_equalizer(MUSIC, choice(&night)).unwrap();
            handle.set_equalizer(DAEMON_KEY, choice(&other)).unwrap();
            handle.set_master_equalizer(choice(&night)).unwrap();
            let before = [&[101, 102][..], &[200], &[600]].map(|pids| tap(pids, NIGHT));
            assert_eq!(tap_curves(&setup), before);
            let starts = setup.source.started().len();

            for curve in [LOUD, desk()] {
                let source = PresetSource::Curve(curve);
                let replaced = handle.replace_preset(night.id, source).unwrap();
                assert_eq!(
                    (replaced.id, &replaced.name, replaced.curve),
                    (night.id, &night.name, curve)
                );
                let now = [
                    tap(&[101, 102], curve),
                    tap(&[200], curve),
                    tap(&[600], NIGHT),
                ];
                let taps = setup.source.tap_equalizers();
                assert!(taps.iter().all(|tap| {
                    now.iter()
                        .any(|wanted| wanted.0 == tap.0 && wanted.1 == tap.2)
                }));
                assert_eq!(tap_curves(&setup), now);
                assert_eq!(handle.master_equalizer().choice, choice(&replaced));
                assert_eq!(music(&setup).equalizer, choice(&replaced));
            }
            assert_eq!(setup.source.started().len(), starts, "the same taps");
            wait_until("saved a moment later", || {
                saved_file(&setup.dir)
                    .is_some_and(|file| file["equalizer_presets"][0]["points"].is_array())
            });
            file_is_current(&setup);
        }

        #[test]
        fn a_flat_preset_replaced_by_a_curve_makes_the_taps_and_back_removes_them() {
            let setup = running("au-presets-flat");
            let handle = &setup.handle;
            let calm = preset(&setup, "Calm", CALM);
            let replace = |curve| {
                let source = PresetSource::Curve(curve);
                handle.replace_preset(calm.id, source).unwrap();
                tap_curves(&setup)
            };
            handle.set_equalizer(MUSIC, choice(&calm)).unwrap();
            assert_eq!(tap_curves(&setup), []);
            assert_eq!(replace(LOUD), [tap(&[200], LOUD)], "an app of its own");
            assert_eq!(replace(CALM), []);

            handle.follow_master_equalizer(MUSIC).unwrap();
            handle.set_master_equalizer(choice(&calm)).unwrap();
            let all = [&[101, 102][..], &[200], &[600]].map(|pids| tap(pids, LOUD));
            assert_eq!(replace(LOUD), all, "through the master");
            assert_eq!(replace(CALM), []);

            handle.set_master_equalizer_on(false);
            assert_eq!(replace(LOUD), [], "the master is off");
            handle.set_master_equalizer_on(true);
            assert_eq!(tap_curves(&setup), all);
        }

        #[test]
        fn a_replaced_preset_tries_a_refused_tap_of_its_users_again() {
            let setup = running("au-presets-replace-refused");
            let handle = &setup.handle;
            let calm = preset(&setup, "Calm", CALM);
            handle.set_equalizer(MUSIC, choice(&calm)).unwrap();
            planned(&setup);
            let replace = |curve| {
                let source = PresetSource::Curve(curve);
                handle.replace_preset(calm.id, source).unwrap();
                drained(&setup);
            };
            for by_master in [false, true] {
                if by_master {
                    replace(CALM);
                    handle
                        .set_equalizer(DAEMON_KEY, EqPreset::Flat.into())
                        .unwrap();
                    handle
                        .set_equalizer(BROWSER_KEY, EqPreset::Flat.into())
                        .unwrap();
                    handle.follow_master_equalizer(MUSIC).unwrap();
                    handle.set_master_equalizer(choice(&calm)).unwrap();
                    drained(&setup);
                }
                setup.source.fail_taps(refusal());
                replace(LOUD);
                assert_eq!(music(&setup).tap_error, refusal(), "{by_master}");
                assert_eq!(
                    music(&setup).equalizer_bands,
                    [6; BANDS],
                    "the preset stays"
                );
                setup.source.fail_taps(None);
                replace(NIGHT);
                assert_eq!(music(&setup).tap_error, None, "{by_master}");
                assert_eq!(tap_curves(&setup), [tap(&[200], NIGHT)], "{by_master}");
            }
        }

        /// "Night" plays in Browser and gets the curve of `source`, which plays "Own": Music, or
        /// the master that Music follows. Both apps want a tap, and both were refused one.
        #[test]
        fn a_preset_replaced_from_a_source_tries_each_refused_tap_again_once() {
            for (index, source) in [PresetSource::App(MUSIC), PresetSource::Master]
                .into_iter()
                .enumerate()
            {
                let setup = running(&format!("au-presets-replace-again-{index}"));
                let handle = &setup.handle;
                let own = preset(&setup, "Own", CALM);
                let night = preset(&setup, "Night", CALM);
                handle.set_equalizer(BROWSER_KEY, choice(&night)).unwrap();
                handle
                    .set_equalizer(DAEMON_KEY, EqPreset::Flat.into())
                    .unwrap();
                if matches!(source, PresetSource::Master) {
                    handle.set_master_equalizer(choice(&own)).unwrap();
                } else {
                    handle.set_equalizer(MUSIC, choice(&own)).unwrap();
                }
                planned(&setup);
                let replace = |id, source| {
                    handle.replace_preset(id, source).unwrap();
                    drained(&setup);
                };
                let errors = || [music(&setup).tap_error, browser(&setup).tap_error];
                let tries = || {
                    let started = setup.source.started();
                    [&[200][..], &[101, 102]].map(|pids| {
                        let tries = started.iter().filter(|start| start.as_slice() == pids);
                        tries.count()
                    })
                };

                setup.source.fail_taps(refusal());
                replace(own.id, PresetSource::Curve(LOUD));
                replace(night.id, PresetSource::Curve(NIGHT));
                assert_eq!(errors(), [refusal(), refusal()], "{source:?}");
                let before = tries();
                replace(night.id, source);
                assert_eq!(tries(), before.map(|count| count + 1), "{source:?}");
                assert_eq!(errors(), [refusal(), refusal()], "{source:?}: still so");

                setup.source.fail_taps(None);
                replace(night.id, source);
                assert_eq!(errors(), [None, None], "{source:?}");
                let both = [tap(&[101, 102], LOUD), tap(&[200], LOUD)];
                assert_eq!(tap_curves(&setup), both, "{source:?}");
            }
        }

        #[test]
        fn a_replaced_preset_leaves_the_error_of_an_app_that_does_not_hear_it() {
            let setup = running("au-presets-replace-others");
            let handle = &setup.handle;
            let night = preset(&setup, "Night", NIGHT);
            for by_silent_master in [false, true] {
                if by_silent_master {
                    setup.source.fail_taps(None);
                    handle.set_master_equalizer(choice(&night)).unwrap();
                    handle.set_master_equalizer_on(false);
                    drained(&setup);
                }
                setup.source.fail_taps(refusal());
                handle.set_volume(MUSIC, 50).unwrap();
                drained(&setup);
                assert_eq!(music(&setup).tap_error, refusal());
                let source = PresetSource::Curve(LOUD);
                handle.replace_preset(night.id, source).unwrap();
                drained(&setup);
                let error = music(&setup).tap_error;
                assert_eq!(error, refusal(), "{by_silent_master}");
            }
        }

        #[test]
        fn a_preset_replaced_from_an_app_or_the_master_plays_there_too() {
            let setup = running("au-presets-replace-from");
            let handle = &setup.handle;
            let night = preset(&setup, "Night", NIGHT);
            handle.set_equalizer(BROWSER_KEY, choice(&night)).unwrap();
            handle.set_equalizer_bands(MUSIC, &[6; BANDS]).unwrap();
            let from_app = handle.replace_preset(night.id, PresetSource::App("Music"));
            let from_app = from_app.unwrap();
            assert_eq!(from_app.curve, LOUD);
            for app in [music(&setup), browser(&setup)] {
                assert_eq!(app.equalizer_own, Some(choice(&from_app)), "{}", app.name);
            }
            assert_eq!(kept_setting(handle, MUSIC).equalizer_custom, [6; BANDS]);

            let drawn = points(&[(300.0, 5.0)]);
            handle.set_master_equalizer_points(drawn).unwrap();
            let from_master = handle.replace_preset(night.id, PresetSource::Master);
            let from_master = from_master.unwrap();
            assert_eq!(from_master.curve, SavedCurve::Points(drawn));
            assert_eq!(handle.master_equalizer().choice, choice(&from_master));
            assert_eq!(handle.master_equalizer().points, drawn);
            assert_eq!(music(&setup).equalizer_points, drawn);
        }

        #[test]
        fn a_deleted_preset_leaves_every_curve_and_tap_and_its_users_play_custom() {
            for (index, curve) in [NIGHT, desk()].into_iter().enumerate() {
                let setup = running(&format!("au-presets-delete-{index}"));
                let handle = &setup.handle;
                let night = preset(&setup, "Night", curve);
                let other = preset(&setup, "Other", LOUD);
                handle.set_equalizer_bands(MUSIC, &[1; BANDS]).unwrap();
                handle.set_equalizer(MUSIC, choice(&night)).unwrap();
                handle.set_equalizer(DAEMON_KEY, choice(&other)).unwrap();
                handle.set_master_equalizer(choice(&night)).unwrap();
                let (taps, starts) = (tap_curves(&setup), setup.source.started().len());
                assert_eq!(taps[0], tap(&[101, 102], curve));

                let deleted = handle.delete_preset(night.id).unwrap();
                let expected = PresetUse {
                    preset: night.clone(),
                    apps: vec![MUSIC.into()],
                    master: true,
                };
                assert_eq!(deleted, expected);
                assert_eq!(handle.presets().list(), std::slice::from_ref(&other));
                assert_eq!(tap_curves(&setup), taps);
                assert_eq!(setup.source.started().len(), starts, "the same taps");
                let kind = match curve {
                    SavedCurve::Bands(_) => EqChoice::Custom,
                    SavedCurve::Points(_) => EqChoice::Points,
                };
                let app = music(&setup);
                assert_eq!(app.equalizer_own, Some(kind));
                assert_eq!(app.equalizer_bands, curve.bands());
                assert_eq!(app.equalizer_points, curve.points());
                let master = handle.master_equalizer();
                assert_eq!((master.choice, master.curve()), (kind, curve.curve()));
                assert_eq!(app_named(&setup, DAEMON_KEY).equalizer, choice(&other));
                wait_until("saved a moment later", || {
                    saved_file(&setup.dir).is_some_and(|file| file["master_equalizer"] == kind.id())
                });
                file_is_current(&setup);
                let again = handle.delete_preset(night.id);
                assert_eq!(again, Err(PresetError::Unknown.into()));
            }
        }

        /// Music plays the flat preset `calm`, then goes to 50 %; `meanwhile` runs while that tap
        /// starts, which is then refused, so Music goes back to its earlier setting.
        fn refused_with(name: &str, meanwhile: impl FnOnce(&AudioHandle, &Preset)) -> Setup {
            let setup = running(name);
            let handle = &setup.handle;
            let calm = preset(&setup, "Calm", CALM);
            handle.set_equalizer(MUSIC, choice(&calm)).unwrap();
            planned(&setup);
            let (entered, answers) = gate_tap_starts(&setup);
            handle.set_volume(MUSIC, 50).unwrap();
            let limit = Duration::from_secs(10);
            assert_eq!(entered.recv_timeout(limit).unwrap(), [200]);
            meanwhile(handle, &calm);
            setup.source.fail_taps(refusal());
            answers.send(refusal()).unwrap();
            drop(answers);
            drained(&setup);
            assert_eq!(music(&setup).volume, 100, "the change is undone");
            assert_eq!(music(&setup).tap_error, refusal());
            setup
        }

        #[test]
        fn a_refused_tap_never_brings_back_a_deleted_preset_or_an_old_curve() {
            let deleted = refused_with("au-presets-undo-delete", |handle, calm| {
                handle.delete_preset(calm.id).unwrap();
            });
            let kept = kept_setting(&deleted.handle, MUSIC);
            assert_eq!(kept.equalizer, Some(EqChoice::Custom));
            assert_eq!(kept.equalizer_custom, [0; BANDS]);
            deleted.handle.shared.reset_volumes(Apply::Wait);
            file_is_current(&deleted);
            let file = saved_file(&deleted.dir).unwrap().to_string();
            assert!(!file.contains("saved:"), "{file}");

            let replaced = refused_with("au-presets-undo-replace", |handle, calm| {
                let source = PresetSource::Curve(LOUD);
                handle.replace_preset(calm.id, source).unwrap();
            });
            let now = replaced.handle.presets().list()[0].clone();
            assert_eq!(now.curve, LOUD);
            let kept = kept_setting(&replaced.handle, MUSIC);
            assert_eq!(kept.equalizer, Some(choice(&now)));

            let undone = refused_with("au-presets-undo-error", |_, _| {});
            let flat = SavedCurve::Points(points(&[(100.0, 0.0)]));
            let calm = undone.handle.presets().list()[0].id;
            let source = PresetSource::Curve(flat);
            undone.handle.replace_preset(calm, source).unwrap();
            drained(&undone);
            let error = music(&undone).tap_error;
            assert_eq!(error, None, "a new curve clears the old error");
        }

        #[test]
        fn a_refused_master_never_brings_back_a_deleted_preset_or_an_old_curve() {
            for (index, delete) in [true, false].into_iter().enumerate() {
                let name = format!("au-presets-undo-master-{index}");
                let mut overlap = Overlap::new(&name, &[MUSIC]);
                let handle = overlap.setup.handle.clone();
                let calm = preset(&overlap.setup, "Calm", CALM);
                handle.set_master_equalizer(choice(&calm)).unwrap();
                overlap.before = handle.master_equalizer();
                planned(&overlap.setup);
                let command = overlap.command(EqPreset::Rock);
                overlap.held(&[200]);
                let end = if delete {
                    handle.delete_preset(calm.id).unwrap();
                    overlap.before.with_curve([0; BANDS])
                } else {
                    let flat = SavedCurve::Points(points(&[(100.0, 0.0)]));
                    let source = PresetSource::Curve(flat);
                    let replaced = handle.replace_preset(calm.id, source).unwrap();
                    overlap.before.with_choice(replaced.saved())
                };
                overlap.refuse();
                command.join().unwrap().unwrap_err();
                overlap.ends_at(end);
            }
        }

        /// Saves "New" from `source`, or gives "Night" its curve, and waits for the tap.
        fn saved_from(setup: &Setup, source: PresetSource, replace: bool) -> PresetSaved {
            // An earlier start still on its way would undo the new choice itself.
            drained(setup);
            let shared = &setup.handle.shared;
            let saved = if replace {
                let id = preset(setup, "Night", NIGHT).id;
                shared.replace_preset(id, source, Apply::Wait)
            } else {
                shared.save_preset("New", source, &[], Apply::Wait)
            };
            let saved = saved.expect("the list changed");
            assert_eq!(saved.preset.curve, LOUD);
            let listed = setup.handle.presets();
            assert_eq!(listed.get(saved.preset.id), Some(&saved.preset));
            saved
        }

        /// Runs `check` for a new and a replaced preset, from Music and from the master.
        fn from_each_source(name: &str, check: impl Fn(Setup, PresetSource, bool)) {
            for (index, (source, replace)) in [
                (PresetSource::App(MUSIC), false),
                (PresetSource::App(MUSIC), true),
                (PresetSource::Master, false),
                (PresetSource::Master, true),
            ]
            .into_iter()
            .enumerate()
            {
                check(running(&format!("{name}-{index}")), source, replace);
            }
        }

        /// Who plays the only preset.
        fn users(setup: &Setup) -> (Vec<String>, bool) {
            let uses = setup.handle.preset_uses();
            assert_eq!(uses.len(), 1);
            (uses[0].apps.clone(), uses[0].master)
        }

        /// `users` when only `source` plays it.
        fn only(source: PresetSource) -> (Vec<String>, bool) {
            match source {
                PresetSource::App(app) => (vec![app.to_string()], false),
                _ => (Vec::new(), true),
            }
        }

        #[test]
        fn a_saved_preset_that_plays_at_its_source_has_no_note() {
            from_each_source("au-presets-note-none", |setup, source, replace| {
                let bands = [6; BANDS];
                setup.handle.set_master_equalizer_bands(&bands).unwrap();
                let saved = saved_from(&setup, source, replace);
                assert_eq!(saved.source, None, "{source:?} {replace}");
                assert_eq!(users(&setup), only(source), "{source:?} {replace}");
            });
        }

        #[test]
        fn a_refused_tap_tells_that_the_saved_preset_is_not_in_use() {
            from_each_source("au-presets-note-undone", |setup, source, replace| {
                setup.source.fail_taps(refusal());
                let bands = [6; BANDS];
                setup.handle.set_master_equalizer_bands(&bands).unwrap();
                let saved = saved_from(&setup, source, replace);
                let note = SourceNote {
                    why: refusal().unwrap().to_string(),
                    in_use: false,
                };
                assert_eq!(saved.source, Some(note), "{source:?} {replace}");
                assert_eq!(users(&setup), (vec![], false), "{source:?} {replace}");
            });
        }

        #[test]
        fn without_an_output_device_the_saved_preset_stays_in_use() {
            from_each_source("au-presets-note-no-output", |setup, source, replace| {
                no_output(&setup);
                let bands = [6; BANDS];
                setup.handle.set_master_equalizer_bands(&bands).unwrap();
                let saved = saved_from(&setup, source, replace);
                let note = SourceNote {
                    why: "there is no audio output device".into(),
                    in_use: true,
                };
                assert_eq!(saved.source, Some(note), "{source:?} {replace}");
                assert_eq!(users(&setup), only(source), "{source:?} {replace}");
                plays_to(&setup, &[], Some("speakers"));
                let taps = tap_curves(&setup);
                assert!(taps.contains(&tap(&[200], LOUD)), "it plays now: {taps:?}");
            });
        }

        #[test]
        fn an_app_refused_on_its_own_device_keeps_the_saved_preset() {
            for replace in [false, true] {
                let setup = with_devices(&format!("au-presets-note-routed-{replace}"));
                let handle = &setup.handle;
                handle.set_master_equalizer_on(true);
                setup.source.fail_taps(refusal());
                handle.set_master_equalizer_bands(&[6; BANDS]).unwrap();
                handle.set_app_output(MUSIC, Some("desk")).unwrap();
                let source = PresetSource::App(MUSIC);
                let saved = saved_from(&setup, source, replace);
                let note = SourceNote {
                    why: refusal().unwrap().to_string(),
                    in_use: true,
                };
                assert_eq!(saved.source, Some(note), "{replace}");
                assert_eq!(users(&setup), only(source), "{replace}");
            }
        }

        #[test]
        fn a_change_of_the_presets_tells_whether_it_was_written() {
            let sources = [
                PresetSource::App(MUSIC),
                PresetSource::Master,
                PresetSource::Curve(LOUD),
            ];
            for (index, source) in sources.into_iter().enumerate() {
                let setup = running(&format!("au-presets-written-{index}"));
                let shared = &setup.handle.shared;
                let bands = [6; BANDS];
                setup.handle.set_master_equalizer_bands(&bands).unwrap();
                let night = preset(&setup, "Night", NIGHT).id;
                drained(&setup);
                let file = setup.dir.path().join("volumes.json");
                for (name, written) in [("Blocked", false), ("Free", true)] {
                    if written {
                        std::fs::remove_dir_all(&file).unwrap();
                    } else {
                        std::fs::remove_file(&file).unwrap();
                        std::fs::create_dir_all(file.join("blocked")).unwrap();
                    }
                    let what = format!("{name} {source:?}");
                    let saved = shared.save_preset(name, source, &[], Apply::Wait).unwrap();
                    assert_eq!((saved.written, saved.source), (written, None), "{what}");
                    let saved = saved.preset;
                    assert_eq!(shared.presets().get(saved.id), Some(&saved), "{what}");

                    let replaced = shared.replace_preset(night, source, Apply::Wait).unwrap();
                    assert_eq!(replaced.written, written, "{what}");
                    assert_eq!(shared.presets().get(night).unwrap().curve, LOUD, "{what}");

                    let new_name = format!("{name} night");
                    let renamed = shared.rename_preset(night, &new_name, &[], Apply::Wait);
                    assert_eq!(renamed.unwrap().written, written, "{what}");
                    assert_eq!(shared.presets().get(night).unwrap().name, new_name);

                    let deleted = shared.delete_preset(saved.id, Apply::Wait).unwrap();
                    assert_eq!(deleted.written, written, "{what}");
                    assert_eq!(deleted.used.preset, saved, "{what}");
                    assert_eq!(shared.presets().get(saved.id), None, "{what}");
                }
                file_is_current(&setup);
            }
        }

        #[test]
        fn a_choice_made_right_after_a_replace_is_not_overwritten_by_it() {
            for (index, source) in [PresetSource::App(MUSIC), PresetSource::Master]
                .into_iter()
                .enumerate()
            {
                let setup = running(&format!("au-presets-replace-between-{index}"));
                let handle = &setup.handle;
                let night = preset(&setup, "Night", NIGHT);
                let bands = [6; BANDS];
                handle.set_master_equalizer_bands(&bands).unwrap();
                handle.set_equalizer_bands(MUSIC, &bands).unwrap();
                drained(&setup);
                let picked = Arc::new(Mutex::new(false));
                let (user, seen) = (handle.clone(), picked.clone());
                handle.on_change(move || {
                    if std::mem::replace(&mut *seen.lock().unwrap(), true) {
                        return;
                    }
                    let rock = EqPreset::Rock.into();
                    match source {
                        PresetSource::Master => user.set_master_equalizer(rock).map(|_| ()),
                        _ => user.set_equalizer(MUSIC, rock).map(|_| ()),
                    }
                    .unwrap();
                });
                let shared = &handle.shared;
                let replaced = shared
                    .replace_preset(night.id, source, Apply::Wait)
                    .unwrap();
                assert_eq!(replaced.preset.curve, LOUD);
                assert!(*picked.lock().unwrap(), "{source:?}");
                let ends = match source {
                    PresetSource::Master => handle.master_equalizer().choice,
                    _ => kept_setting(handle, MUSIC).equalizer.unwrap(),
                };
                assert_eq!(ends, EqPreset::Rock.into(), "{source:?}");
            }
        }

        #[test]
        fn a_rename_changes_only_the_name() {
            let setup = running("au-presets-rename");
            let handle = &setup.handle;
            let night = preset(&setup, "Night", NIGHT);
            let desk = preset(&setup, "Desk", desk());
            handle.set_equalizer(MUSIC, choice(&night)).unwrap();
            let taps = tap_curves(&setup);
            let starts = setup.source.started().len();

            let renamed = handle.rename_preset(night.id, " Late  night ", &[]);
            let renamed = renamed.unwrap();
            let expected = Preset {
                name: "Late night".into(),
                ..night
            };
            assert_eq!(renamed, expected);
            assert_eq!(handle.presets().list(), [expected, desk.clone()]);
            assert_eq!(music(&setup).equalizer, choice(&renamed));
            assert_eq!(tap_curves(&setup), taps);
            assert_eq!(setup.source.started().len(), starts);
            wait_until("saved a moment later", || {
                saved_file(&setup.dir)
                    .is_some_and(|file| file["equalizer_presets"][0]["name"] == "Late night")
            });

            let before = state(&setup);
            let reserved = ["Rock".to_string()];
            for (id, name, error) in [
                (night.id, "DESK", PresetError::Taken("Desk".into())),
                (night.id, "rock", PresetError::Reserved),
                (night.id, " ", PresetError::Empty),
                (desk.id + 1, "New", PresetError::Unknown),
            ] {
                let refused = handle.rename_preset(id, name, &reserved);
                assert_eq!(refused, Err(error.into()), "{id} {name:?}");
            }
            assert_eq!(state(&setup), before);
        }

        #[test]
        fn a_refused_save_or_replace_changes_nothing() {
            let setup = running("au-presets-refused");
            let handle = &setup.handle;
            let night = preset(&setup, "Night", NIGHT);
            handle.set_equalizer(BROWSER_KEY, choice(&night)).unwrap();
            handle.set_equalizer_bands(MUSIC, &[0; BANDS]).unwrap();
            handle.shared.reset_volumes(Apply::Wait);
            let before = state(&setup);
            let reserved = ["Rock".to_string()];
            let save = |name, source| handle.save_preset(name, source, &reserved);
            let flat = Err(PresetChangeError::Flat);
            for source in [PresetSource::App(MUSIC), PresetSource::Master] {
                assert_eq!(save("New", source), flat, "{source:?}");
                assert_eq!(handle.replace_preset(night.id, source), flat, "{source:?}");
            }
            let curve = PresetSource::Curve(LOUD);
            for source in [PresetSource::App(BROWSER_KEY), curve] {
                let taken = PresetError::Taken("Night".into());
                assert_eq!(save("night", source), Err(taken.into()), "{source:?}");
                let reserved = Err(PresetError::Reserved.into());
                assert_eq!(save("ROCK", source), reserved, "{source:?}");
                let unknown = Err(PresetError::Unknown.into());
                assert_eq!(handle.replace_preset(night.id + 1, source), unknown);
            }
            for app in ["nobody", "us.zoom.xos"] {
                let source = PresetSource::App(app);
                for refused in [save("New", source), handle.replace_preset(night.id, source)] {
                    let Err(PresetChangeError::Refused(why)) = refused else {
                        panic!("{app}: {refused:?}");
                    };
                    let same = handle.set_equalizer(app, EqPreset::Rock.into());
                    assert_eq!(Err(why), same, "the reason every change gives");
                }
            }
            assert_eq!(state(&setup), before);
        }

        #[test]
        fn the_13th_preset_is_refused_from_a_curve_an_app_and_the_master() {
            let setup = running("au-presets-full");
            let handle = &setup.handle;
            for index in 1..MAX_PRESETS {
                preset(&setup, &format!("P{index}"), NIGHT);
            }
            handle.set_equalizer_bands(MUSIC, &[3; BANDS]).unwrap();
            handle.set_master_equalizer_bands(&[4; BANDS]).unwrap();
            let twelfth = handle.save_preset("P12", PresetSource::App(MUSIC), &[]);
            assert_eq!(twelfth.unwrap().curve, SavedCurve::Bands([3; BANDS]));
            handle.set_equalizer_bands(MUSIC, &[5; BANDS]).unwrap();
            handle.shared.reset_volumes(Apply::Wait);
            let before = state(&setup);
            for source in [
                PresetSource::Curve(LOUD),
                PresetSource::App(MUSIC),
                PresetSource::Master,
            ] {
                let refused = handle.save_preset("P13", source, &[]);
                assert_eq!(refused, Err(PresetError::Full.into()), "{source:?}");
            }
            assert_eq!(state(&setup), before);
        }

        #[test]
        fn a_choice_held_since_before_a_change_plays_the_presets_curve_now_or_is_refused() {
            let setup = running("au-presets-stale");
            let handle = &setup.handle;
            let old = preset(&setup, "Night", NIGHT);
            let source = PresetSource::Curve(LOUD);
            let new = handle.replace_preset(old.id, source).unwrap();
            handle.set_equalizer(MUSIC, choice(&old)).unwrap();
            handle.set_master_equalizer(choice(&old)).unwrap();
            assert_eq!(music(&setup).equalizer, choice(&new));
            assert_eq!(handle.master_equalizer().choice, choice(&new));

            handle.delete_preset(old.id).unwrap();
            handle.shared.reset_volumes(Apply::Wait);
            let before = state(&setup);
            for refused in [
                handle.set_equalizer(MUSIC, choice(&new)),
                handle.set_master_equalizer(choice(&new)),
            ] {
                let why = refused.unwrap_err();
                assert!(why.contains("does not exist"), "{why}");
            }
            assert_eq!(state(&setup), before);
        }

        #[test]
        fn a_reset_of_one_app_or_all_keeps_the_presets() {
            let setup = running("au-presets-reset");
            let handle = &setup.handle;
            let night = preset(&setup, "Night", NIGHT);
            let used_by = |setup: &Setup| {
                let uses = setup.handle.preset_uses();
                assert_eq!(uses.len(), 1);
                (uses[0].apps.clone(), uses[0].master)
            };
            for app in [MUSIC, BROWSER_KEY] {
                handle.set_equalizer(app, choice(&night)).unwrap();
            }
            handle.set_master_equalizer(choice(&night)).unwrap();
            let both = vec![MUSIC.to_string(), BROWSER_KEY.into()];
            assert_eq!(used_by(&setup), (both, true));
            handle.shared.reset(Some(MUSIC), Apply::Wait).unwrap();
            assert_eq!(used_by(&setup), (vec![BROWSER_KEY.into()], true));
            handle.shared.reset(None, Apply::Wait).unwrap();
            assert_eq!(used_by(&setup), (vec![], false));
            assert_eq!(handle.presets().list(), [night]);
            file_is_current(&setup);
        }

        /// What every change of the presets answers, by its name.
        fn every_change(handle: &AudioHandle) -> Vec<(String, Option<PresetChangeError>)> {
            let mut answers = Vec::new();
            for source in [
                PresetSource::App(MUSIC),
                PresetSource::Master,
                PresetSource::Curve(LOUD),
            ] {
                let saved = handle.save_preset("New", source, &[]).err();
                answers.push((format!("save {source:?}"), saved));
                let replaced = handle.replace_preset(1, source).err();
                answers.push((format!("replace {source:?}"), replaced));
            }
            answers.push(("rename".into(), handle.rename_preset(1, "New", &[]).err()));
            answers.push(("delete".into(), handle.delete_preset(1).err()));
            answers
        }

        const WITH_PRESET: &str = r#"{"version":1,"apps":{"com.apple.Music":{"volume":100,"muted":false,"equalizer":"saved:1"}},"master_equalizer":"saved:1","equalizer_presets":[{"id":1,"name":"Night","bands":[1,1,1,1,1,1,1,1,1,1]}]}"#;

        #[test]
        fn every_change_is_refused_without_an_app_equalizer_or_while_not_running() {
            let absent = native_boost().with(
                toolcrab_platform::Capability::AppEqualizer,
                toolcrab_platform::Support::Absent,
            );
            let mut setup = saved_setup("au-presets-absent", WITH_PRESET, absent);
            setup.handle.set_master_equalizer_on(true);
            started(&mut setup);
            let why = toolcrab_platform::Unsupported("an equalizer for one app").to_string();
            for (what, error) in every_change(&setup.handle) {
                let refused = PresetChangeError::Refused(why.clone());
                assert_eq!(error, Some(refused), "{what}");
            }
            assert!(tap_curves(&setup).is_empty());
            setup.handle.shared.reset_volumes(Apply::Wait);
            let file: Value = serde_json::from_str(WITH_PRESET).unwrap();
            assert_eq!(saved_file(&setup.dir), Some(file), "kept in the file");

            let mut setup = saved_setup("au-presets-stopped", WITH_PRESET, native_boost());
            setup.handle.set_master_equalizer_on(true);
            let stopped = |setup: &Setup, when: &str, why: &str| {
                for (what, error) in every_change(&setup.handle) {
                    let refused = PresetChangeError::Refused(why.into());
                    assert_eq!(error, Some(refused), "{when}: {what}");
                }
            };
            let not_running = "per-app audio is not running";
            let app_equalizer = Some(toolcrab_platform::Capability::AppEqualizer);
            let offered = toolcrab_platform::capabilities().offers(app_equalizer);
            stopped(
                &setup,
                "before the start",
                if offered { not_running } else { &why },
            );
            started(&mut setup);
            assert_eq!(setup.handle.preset_uses().len(), 1);
            assert!(setup.registry.sync(&|_| false).is_empty());
            stopped(&setup, "after the stop", not_running);
        }

        #[test]
        fn a_master_that_is_off_is_no_source_and_its_followers_play_flat() {
            let mut setup = saved_setup("au-presets-master-off", WITH_PRESET, native_boost());
            started(&mut setup);
            let handle = &setup.handle;
            let off = handle.set_master_equalizer(EqPreset::Rock.into());
            let off = PresetChangeError::Refused(off.unwrap_err());
            let master = PresetSource::Master;
            assert_eq!(handle.save_preset("New", master, &[]), Err(off.clone()));
            assert_eq!(handle.replace_preset(1, master), Err(off));
            let follower = PresetSource::App(BROWSER_KEY);
            let flat = Err(PresetChangeError::Flat);
            assert_eq!(handle.save_preset("New", follower, &[]), flat);
            assert_eq!(handle.replace_preset(1, follower), flat);
            assert_eq!(handle.presets().list().len(), 1);
        }

        #[test]
        fn every_change_tells_the_mixer_and_is_saved_a_moment_later() {
            let setup = running("au-presets-notice");
            let handle = &setup.handle;
            let calls = Arc::new(Mutex::new(0));
            let counted = calls.clone();
            handle.on_change(move || *counted.lock().unwrap() += 1);
            let settled = || {
                drained(&setup);
                *calls.lock().unwrap() = 0;
            };
            let told_and_saved = |what: &str, saved: Value| {
                assert!(*calls.lock().unwrap() > 0, "{what}");
                wait_until(what, || {
                    let file = saved_file(&setup.dir).unwrap_or_default();
                    file["equalizer_presets"] == saved
                });
                settled();
            };
            settled();
            let calm = handle.save_preset("Calm", PresetSource::Curve(CALM), &[]);
            let id = calm.unwrap().id;
            let entry = |name: &str, db: i8| {
                let bands = [db; BANDS];
                json!([{ "id": id, "name": name, "bands": bands }])
            };
            told_and_saved("save", entry("Calm", 0));
            handle.rename_preset(id, "Quiet", &[]).unwrap();
            told_and_saved("rename", entry("Quiet", 0));
            let source = PresetSource::Curve(LOUD);
            handle.replace_preset(id, source).unwrap();
            told_and_saved("replace", entry("Quiet", 6));
            handle.delete_preset(id).unwrap();
            told_and_saved("delete", Value::Null);
        }
    }
}
