//! Volume settings, which apps may be controlled, and the plan of which taps to create,
//! rebuild or remove. Pure logic, no Core Audio.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use toolcrab_platform::equalizer::{BANDS, EqCurve, EqGains, EqPreset, MAX_BAND_DB};
use toolcrab_platform::{AppId, AppIdKind, BoostProblem, Capabilities, Capability, Pid, TapError};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use super::apps::AppRow;
use super::balance::{MAX_BALANCE, snap_balance};
use super::duck::{Duck, duckable, ducked_gain};
use super::points::EqPoints;
use super::presets::{SavedCurve, SavedEq};

/// Highest volume in percent (200 = twice as loud).
pub const MAX_VOLUME: u16 = 200;

/// The highest volume the mixer offers: [`MAX_VOLUME`] where this system boosts an app, and where
/// the boost waits for a switch only while `boost_on`; 100 elsewhere.
pub fn max_volume(capabilities: &Capabilities, boost_on: bool) -> u16 {
    let boosts = capabilities.offers(Some(Capability::AppBoost));
    let switched = capabilities.offers(Some(Capability::DelayedBoost));
    if boosts && (boost_on || !switched) {
        MAX_VOLUME
    } else {
        100
    }
}

/// A row's volume as the mute-at-zero rule sees it: an app, the speakers or the microphone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    /// Percent.
    pub volume: u16,
    /// `None`: the row has no mute control.
    pub muted: Option<bool>,
    /// The volume before a Toolcrab change brought it to 0; kept while it stays at 0.
    pub before_zero: Option<u16>,
}

/// A change Toolcrab makes to a row (a slider, a key, a button or a command).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Set the volume (percent). `start` is the row when a slider drag began: reaching 0
    /// remembers its volume (its `before_zero` when it began at 0) instead of the last step.
    Volume {
        volume: u16,
        start: Option<Level>,
    },
    Mute(bool),
}

/// The mute-at-zero rule for Toolcrab's own changes: a volume of 0 mutes, a volume above 0
/// unmutes, and unmuting at 0 brings back the volume before 0, else `fallback`, else leaves
/// it at 0. A row without a mute control only gets its volume.
pub fn mute_at_zero(old: Level, change: Change, fallback: Option<u16>) -> Level {
    let muted = |on: bool| old.muted.map(|_| on);
    match change {
        Change::Volume { volume: 0, start } => {
            let from = start.unwrap_or(old);
            Level {
                volume: 0,
                muted: muted(true),
                before_zero: if from.volume > 0 {
                    Some(from.volume)
                } else {
                    from.before_zero
                },
            }
        }
        Change::Volume { volume, .. } => Level {
            volume,
            muted: muted(false),
            before_zero: None,
        },
        Change::Mute(false) if old.volume == 0 => {
            let volume = old.before_zero.or(fallback).unwrap_or(0);
            Level {
                volume,
                muted: muted(false),
                before_zero: if volume > 0 { None } else { old.before_zero },
            }
        }
        Change::Mute(on) => Level {
            muted: muted(on),
            ..old
        },
    }
}

/// A device volume (0..=1) as a whole percent (NaN: 0).
pub fn device_percent(volume: f32) -> u16 {
    (volume.clamp(0.0, 1.0) * 100.0).round() as u16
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
    /// The app's own equalizer, saved as [`EqChoice::stored_id`]; `None` follows the master
    /// equalizer. Absent in older files, and an unknown id, follows.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "own_choice_id",
        deserialize_with = "lenient_own_choice"
    )]
    pub equalizer: Option<EqChoice>,
    /// The user's own curve in whole dB per band ([`toolcrab_platform::equalizer::BAND_HZ`] order),
    /// each within ±12; kept while a preset plays or the app follows, so [`EqChoice::Custom`]
    /// returns to it. Unreadable: all zeros.
    #[serde(
        default,
        skip_serializing_if = "is_zero_curve",
        deserialize_with = "lenient_curve"
    )]
    pub equalizer_custom: [i8; BANDS],
    /// The user's own points; kept while anything else plays, so [`EqChoice::Points`] returns to
    /// them. Absent: none.
    #[serde(default, skip_serializing_if = "EqPoints::is_empty")]
    pub equalizer_points: EqPoints,
    /// [`Level::before_zero`]; not saved, so it lasts until Toolcrab quits.
    #[serde(skip)]
    pub before_zero: Option<u16>,
}

fn is_centre(balance: &i32) -> bool {
    *balance == 0
}

/// An app's equalizer: a named preset, the user's own curve ([`Setting::equalizer_custom`]), the
/// user's own points ([`Setting::equalizer_points`]) or a preset the user saved
/// ([`super::Presets`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqChoice {
    Preset(EqPreset),
    Custom,
    Points,
    Saved(SavedEq),
}

impl Default for EqChoice {
    fn default() -> Self {
        Self::Preset(EqPreset::Flat)
    }
}

impl From<EqPreset> for EqChoice {
    fn from(preset: EqPreset) -> Self {
        Self::Preset(preset)
    }
}

impl From<SavedEq> for EqChoice {
    fn from(saved: SavedEq) -> Self {
        Self::Saved(saved)
    }
}

/// What `volumes.json` puts before the id of a saved preset.
const SAVED_PREFIX: &str = "saved:";

impl EqChoice {
    /// The id for commands: the preset's id, `"custom"`, `"points"`, or `"saved"` for every saved
    /// preset ([`Self::from_id`] does not take that one).
    pub fn id(self) -> &'static str {
        match self {
            Self::Preset(preset) => preset.id(),
            Self::Custom => "custom",
            Self::Points => "points",
            Self::Saved(_) => "saved",
        }
    }

    /// The id in `volumes.json`: [`Self::id`], and `"saved:<id>"` for a saved preset.
    fn stored_id(self) -> String {
        match self {
            Self::Saved(saved) => format!("{SAVED_PREFIX}{}", saved.id),
            choice => choice.id().to_string(),
        }
    }

    /// The choice [`Self::stored_id`] names. A saved preset comes with a flat curve:
    /// [`super::Presets::resolve`] fills in the one it has.
    fn from_stored_id(id: &str) -> Option<Self> {
        match id.strip_prefix(SAVED_PREFIX) {
            Some(id) => Some(Self::Saved(SavedEq {
                id: id.parse().ok()?,
                curve: SavedCurve::Bands([0; BANDS]),
            })),
            None => Self::from_id(id),
        }
    }

    /// True when points play: the user's own or a saved preset's.
    fn plays_points(self) -> bool {
        match self {
            Self::Points => true,
            Self::Saved(saved) => matches!(saved.curve, SavedCurve::Points(_)),
            Self::Preset(_) | Self::Custom => false,
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "custom" => Some(Self::Custom),
            "points" => Some(Self::Points),
            id => EqPreset::from_id(id).map(Self::Preset),
        }
    }

    /// Every id [`Self::from_id`] takes: the presets in order, then `"custom"` and `"points"`.
    pub fn ids() -> Vec<&'static str> {
        EqPreset::ALL
            .iter()
            .map(|preset| preset.id())
            .chain(["custom", "points"])
            .collect()
    }
}

/// `db` clamped to one band's range, ±[`MAX_BAND_DB`].
pub fn band_db(db: i64) -> i8 {
    let max = MAX_BAND_DB as i64;
    db.clamp(-max, max) as i8
}

/// An equalizer as chosen: a preset, [`EqChoice::Custom`] or [`EqChoice::Points`], with the custom
/// curve and the points each kept while something else plays. The master equalizer is one; an app's
/// own ([`Setting::equalizer`]) is another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EqSetting {
    pub choice: EqChoice,
    /// Whole dB per band ([`toolcrab_platform::equalizer::BAND_HZ`] order), each within ±12.
    pub custom: [i8; BANDS],
    pub points: EqPoints,
}

impl EqSetting {
    /// This equalizer playing `choice`; the custom curve and the points stay.
    pub fn with_choice(self, choice: impl Into<EqChoice>) -> Self {
        Self {
            choice: choice.into(),
            ..self
        }
    }

    /// This equalizer playing its custom curve with `band` (below [`BANDS`]) at `db` (clamped to
    /// ±12). From a preset, the curve first becomes that preset's, so only one band moves; from
    /// points, a saved preset's too, the kept custom curve plays again.
    pub fn with_band(self, band: usize, db: i64) -> Self {
        let mut curve = if self.choice.plays_points() {
            self.custom
        } else {
            self.bands()
        };
        curve[band] = band_db(db);
        self.with_curve(curve.map(i64::from))
    }

    /// This equalizer playing the custom `curve` (each band clamped to ±12).
    pub fn with_curve(self, curve: [i64; BANDS]) -> Self {
        Self {
            choice: EqChoice::Custom,
            custom: curve.map(band_db),
            ..self
        }
    }

    /// This equalizer playing `points`; the custom curve stays.
    pub fn with_points(self, points: EqPoints) -> Self {
        Self {
            choice: EqChoice::Points,
            points,
            ..self
        }
    }

    /// This equalizer after the saved preset `saved.id` got `saved`'s curve: it plays that one
    /// if it plays the preset, else nothing changes.
    pub fn with_replaced_preset(self, saved: SavedEq) -> Self {
        match self.choice {
            EqChoice::Saved(playing) if playing.id == saved.id => self.with_choice(saved),
            _ => self,
        }
    }

    /// This equalizer after the saved preset `id` was deleted: if it plays the preset, the sound
    /// stays as its own custom curve or points, over the ones it kept; else nothing changes.
    pub fn without_preset(self, id: u32) -> Self {
        match self.choice {
            EqChoice::Saved(playing) if playing.id == id => match playing.curve {
                SavedCurve::Bands(bands) => self.with_curve(bands.map(i64::from)),
                SavedCurve::Points(points) => self.with_points(points),
            },
            _ => self,
        }
    }

    /// This equalizer without its points; what plays stays, flat if it was the points.
    pub fn without_points(self) -> Self {
        Self {
            points: EqPoints::default(),
            ..self
        }
    }

    /// The ten sliders' curve that plays, in whole dB: the preset's gains rounded, or the custom or
    /// the saved curve; all zeros while points play ([`Self::playing_points`]).
    pub fn bands(&self) -> [i8; BANDS] {
        match self.choice {
            EqChoice::Preset(preset) => preset.gains().0.map(|db| band_db(db.round() as i64)),
            EqChoice::Custom => self.custom,
            EqChoice::Points => [0; BANDS],
            EqChoice::Saved(saved) => saved.curve.bands(),
        }
    }

    /// The points that play, the user's own or a saved preset's; none under ten sliders.
    pub fn playing_points(&self) -> EqPoints {
        match self.choice {
            EqChoice::Points => self.points,
            EqChoice::Saved(saved) => saved.curve.points(),
            EqChoice::Preset(_) | EqChoice::Custom => EqPoints::default(),
        }
    }

    /// What the tap plays: the preset's, the custom or the saved gains as ten peaks, or the
    /// points.
    pub fn curve(&self) -> EqCurve {
        match self.choice {
            EqChoice::Preset(preset) => preset.gains().into(),
            EqChoice::Custom => EqGains(self.custom.map(f32::from)).into(),
            EqChoice::Points => self.points.curve(),
            EqChoice::Saved(saved) => saved.curve.curve(),
        }
    }
}

pub(super) fn is_flat(choice: &EqChoice) -> bool {
    *choice == EqChoice::default()
}

pub(super) fn is_zero_curve(curve: &[i8; BANDS]) -> bool {
    curve.iter().all(|&db| db == 0)
}

pub(super) fn choice_id<S: serde::Serializer>(
    choice: &EqChoice,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&choice.stored_id())
}

fn own_choice_id<S: serde::Serializer>(
    choice: &Option<EqChoice>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    choice_id(&choice.unwrap_or_default(), serializer)
}

/// A stored value whose numbers may lie beyond f64: such a number is the f64 limit of its sign,
/// so the reader brings it into range like any other. `serde_json` alone refuses it, and the
/// whole file with it.
pub(super) fn lenient_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Value, D::Error> {
    // The deepest stored value: a number in a point in the list of a preset in a list.
    const DEPTH: u8 = 4;
    Ok(saturated(
        &Box::<RawValue>::deserialize(deserializer)?,
        DEPTH,
    ))
}

/// `raw` with each number within f64; a part that cannot be read, or lies deeper than `depth`
/// lists and objects next to such a number, is null.
fn saturated(raw: &RawValue, depth: u8) -> Value {
    let text = raw.get();
    if let Ok(value) = serde_json::from_str(text) {
        return value;
    }
    if let Ok(number) = text.parse::<f64>() {
        return number.clamp(f64::MIN, f64::MAX).into();
    }
    let Some(depth) = depth.checked_sub(1) else {
        return Value::Null;
    };
    if let Ok(items) = serde_json::from_str::<Vec<&RawValue>>(text) {
        return items.into_iter().map(|raw| saturated(raw, depth)).collect();
    }
    serde_json::from_str::<BTreeMap<String, &RawValue>>(text).map_or(Value::Null, |fields| {
        fields
            .into_iter()
            .map(|(key, raw)| (key, saturated(raw, depth)))
            .collect()
    })
}

/// A stored app choice: a known id is that choice; anything else follows the master (`None`).
fn lenient_own_choice<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<EqChoice>, D::Error> {
    let value = lenient_value(deserializer)?;
    Ok(value.as_str().and_then(EqChoice::from_stored_id))
}

/// A stored master choice: a known id is that choice; anything else is the flat preset.
pub(super) fn lenient_choice<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<EqChoice, D::Error> {
    Ok(lenient_own_choice(deserializer)?.unwrap_or_default())
}

/// A stored curve: [`BANDS`] numbers, each rounded and clamped; anything else is all zeros.
pub(super) fn lenient_curve<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<[i8; BANDS], D::Error> {
    Ok(curve_of_json(&lenient_value(deserializer)?).unwrap_or_default())
}

/// The curve of [`BANDS`] numbers in `value`, each rounded and clamped; `None` for anything else.
pub(super) fn curve_of_json(value: &Value) -> Option<[i8; BANDS]> {
    let dbs: Option<Vec<i8>> = value
        .as_array()?
        .iter()
        .map(|db| db.as_f64().map(|db| band_db(db.round() as i64)))
        .collect();
    dbs?.try_into().ok()
}

/// A stored balance: a number is rounded, clamped and snapped; anything else is the centre.
fn lenient_balance<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i32, D::Error> {
    let value = lenient_value(deserializer)?;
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
            equalizer: None,
            equalizer_custom: [0; BANDS],
            equalizer_points: EqPoints::default(),
            before_zero: None,
        }
    }
}

impl Setting {
    /// A setting with the volume clamped to 0–200, at the centre.
    pub fn new(volume: i64, muted: bool) -> Self {
        Self {
            volume: volume.clamp(0, i64::from(MAX_VOLUME)) as u16,
            muted,
            ..Setting::default()
        }
    }

    /// This setting with `volume` (clamped to 0–200), keeping the mute and the balance; the
    /// volume before 0 stays only at 0.
    pub fn with_volume(self, volume: i64) -> Self {
        let volume = Setting::new(volume, false).volume;
        Self {
            volume,
            before_zero: self.before_zero.filter(|_| volume == 0),
            ..self
        }
    }

    /// This setting as [`mute_at_zero`] sees it.
    pub fn level(self) -> Level {
        Level {
            volume: self.volume,
            muted: Some(self.muted),
            before_zero: self.before_zero,
        }
    }

    /// This setting after Toolcrab's `change` by [`mute_at_zero`]; unmuting at 0 with no volume
    /// remembered goes to 100 %. The balance stays.
    pub fn changed(self, change: Change) -> Self {
        let change = match change {
            Change::Volume { volume, start } => Change::Volume {
                volume: volume.min(MAX_VOLUME),
                start,
            },
            mute => mute,
        };
        let new = mute_at_zero(self.level(), change, Some(Setting::default().volume));
        Self {
            volume: new.volume,
            muted: new.muted.unwrap_or(self.muted),
            before_zero: new.before_zero,
            ..self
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

    /// This setting with its own equalizer `choice`; the custom curve and the points stay.
    pub fn with_equalizer(self, choice: impl Into<EqChoice>) -> Self {
        Self {
            equalizer: Some(choice.into()),
            ..self
        }
    }

    /// This setting following the master equalizer; its custom curve and points stay.
    pub fn following(self) -> Self {
        Self {
            equalizer: None,
            ..self
        }
    }

    /// This setting playing its own custom curve with `band` (below [`BANDS`]) at `db` (clamped to
    /// ±12), starting from the curve that plays with `master` ([`Self::equalizer_with`]), or from
    /// its own custom curve while points play; its own points stay.
    pub fn with_equalizer_band(self, band: usize, db: i64, master: EqSetting) -> Self {
        let mut eq = self.equalizer_with(master);
        if eq.choice.plays_points() {
            eq.custom = self.equalizer_custom;
        }
        eq.points = self.equalizer_points;
        self.with_eq(eq.with_band(band, db))
    }

    /// This setting playing the custom `curve` (each band clamped to ±12); its points stay.
    pub fn with_equalizer_curve(self, curve: [i64; BANDS]) -> Self {
        self.with_eq(self.own_eq().with_curve(curve))
    }

    /// This setting playing its own `points`; its custom curve stays.
    pub fn with_equalizer_points(self, points: EqPoints) -> Self {
        self.with_eq(self.own_eq().with_points(points))
    }

    /// This setting without its own points; what plays stays, flat if it was the points.
    pub fn without_equalizer_points(self) -> Self {
        Self {
            equalizer_points: EqPoints::default(),
            ..self
        }
    }

    /// This setting after a saved preset got a new curve ([`EqSetting::with_replaced_preset`]).
    pub fn with_replaced_preset(self, saved: SavedEq) -> Self {
        self.with_own_eq(|eq| eq.with_replaced_preset(saved))
    }

    /// This setting after the saved preset `id` was deleted ([`EqSetting::without_preset`]).
    pub fn without_preset(self, id: u32) -> Self {
        self.with_own_eq(|eq| eq.without_preset(id))
    }

    /// This setting with its own equalizer changed; one that follows the master stays as it is.
    fn with_own_eq(self, change: impl FnOnce(EqSetting) -> EqSetting) -> Self {
        match self.equalizer {
            Some(_) => self.with_eq(change(self.own_eq())),
            None => self,
        }
    }

    /// The app's own equalizer; flat, with the kept curve and points, while it follows.
    fn own_eq(&self) -> EqSetting {
        EqSetting {
            choice: self.equalizer.unwrap_or_default(),
            custom: self.equalizer_custom,
            points: self.equalizer_points,
        }
    }

    fn with_eq(self, eq: EqSetting) -> Self {
        Self {
            equalizer: Some(eq.choice),
            equalizer_custom: eq.custom,
            equalizer_points: eq.points,
            ..self
        }
    }

    /// The equalizer that plays: the app's own, or `master` while it follows.
    pub fn equalizer_with(&self, master: EqSetting) -> EqSetting {
        match self.equalizer {
            Some(_) => self.own_eq(),
            None => master,
        }
    }

    /// This setting with `master`'s curve as its own while it follows.
    pub fn resolved(self, master: EqSetting) -> Self {
        self.with_eq(self.equalizer_with(master))
    }

    /// The own sliders' curve that plays ([`EqSetting::bands`]); a following setting is flat here
    /// (see [`Self::resolved`]).
    pub fn equalizer_bands(&self) -> [i8; BANDS] {
        self.equalizer_with(EqSetting::default()).bands()
    }

    /// The own points that play ([`EqSetting::playing_points`]); none while following.
    pub fn playing_points(&self) -> EqPoints {
        self.equalizer_with(EqSetting::default()).playing_points()
    }

    /// What the tap plays ([`EqSetting::curve`]); a following setting is flat here.
    pub fn equalizer_curve(&self) -> EqCurve {
        self.equalizer_with(EqSetting::default()).curve()
    }

    /// This setting with the volume at most `max`; the rest of the setting stays.
    pub fn capped(self, max: u16) -> Self {
        Self {
            volume: self.volume.min(max),
            ..self
        }
    }

    /// True when there is nothing to remember: 100 %, not muted, at the centre, following the
    /// master equalizer, no custom curve and no points.
    pub fn is_default(&self) -> bool {
        Setting {
            before_zero: None,
            ..*self
        } == Setting::default()
    }

    /// True when the app plays as it would untouched (100 %, not muted, at the centre, a flat curve
    /// playing): it needs no volume tap. A custom curve or points kept while something else plays
    /// do not count. Asked of a [`Self::resolved`] setting, so a following app hears the master.
    pub fn plays_default(&self) -> bool {
        self.keeps_own_volume() && self.equalizer_curve().is_flat()
    }

    /// True when the app keeps the volume it has in the system mixer (100 %, not muted, at the
    /// centre), whatever its equalizer.
    pub fn keeps_own_volume(&self) -> bool {
        Setting {
            equalizer: None,
            equalizer_custom: [0; BANDS],
            equalizer_points: EqPoints::default(),
            ..*self
        }
        .is_default()
    }

    /// What is not heard while the copy of the app's sound cannot play; `None` when the setting
    /// needs no copy: silent, or flat and at most 100 %. Asked of a [`Self::resolved`] setting, so
    /// a following app hears the master.
    pub fn needs_replay(&self) -> Option<Lost> {
        if self.gain() == 0.0 {
            None
        } else if !self.equalizer_curve().is_flat() {
            Some(Lost::Equalizer)
        } else {
            (self.volume > 100).then_some(Lost::Boost)
        }
    }

    /// The balance as the tap takes it, -1 (full left) to 1 (full right).
    pub fn balance_factor(&self) -> f32 {
        snap_balance(self.balance) as f32 / MAX_BALANCE as f32
    }

    /// The factor samples are multiplied with (see [`gain_of_percent`]); 0 when muted.
    pub fn gain(&self) -> f32 {
        if self.muted {
            return 0.0;
        }
        gain_of_percent(f32::from(self.volume))
    }
}

/// What an app's sound misses while its copy cannot play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// The volume above 100 %.
    Boost,
    /// The equalizer, and the volume above 100 % if there is one.
    Equalizer,
}

/// Why a part of an app's setting is not heard. The text is the English reason of the commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayProblem {
    pub lost: Lost,
    pub why: BoostProblem,
}

impl std::fmt::Display for ReplayProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.lost == Lost::Boost {
            return self.why.fmt(f);
        }
        f.write_str(match self.why {
            BoostProblem::Helper => {
                "its equalizer cannot play: its sound comes from a helper process"
            }
            BoostProblem::SeveralDevices => {
                "its equalizer cannot play: it plays on several devices"
            }
            BoostProblem::StartedToolcrab => {
                "its equalizer cannot play: Toolcrab was started from it"
            }
            BoostProblem::CaptureFailed => {
                "its equalizer cannot play: the system stopped the copy of its sound"
            }
        })
    }
}

/// The factor samples are multiplied with at `volume` percent, clamped to 0..=[`MAX_VOLUME`]:
/// (v/100)² up to 100 % (so the slider feels even to the ear), then linear up to 2.0 at 200 %.
pub fn gain_of_percent(volume: f32) -> f32 {
    let volume = volume.clamp(0.0, f32::from(MAX_VOLUME));
    if volume <= 100.0 {
        (volume / 100.0).powi(2)
    } else {
        1.0 + (volume - 100.0) / 100.0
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

/// Bundle id prefixes that are not tapped, with the reason. A [`Denial::CallApp`] is tapped once
/// the user allows call apps.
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

/// The apps of [`NEVER_CONTROLLED`] that run on Linux or Windows, as those name them: a
/// desktop-file or Flatpak id, an AUMID, or an executable's file name without `.exe`, in lowercase;
/// a trailing `*` matches any rest. Only the ducking leaves them alone ([`duck_denial`]): the user
/// may control them there.
pub const NEVER_DUCKED: &[(&str, Denial)] = &[
    ("zoom", Denial::CallApp),
    ("us.zoom.zoom", Denial::CallApp),
    ("zoom-client_*", Denial::CallApp),
    ("ms-teams", Denial::CallApp),
    ("teams", Denial::CallApp),
    ("msteams_*", Denial::CallApp),
    ("teams-for-linux*", Denial::CallApp),
    ("com.github.ismaelmartinez.teams_for_linux", Denial::CallApp),
    ("discord*", Denial::CallApp),
    ("com.discordapp.discord*", Denial::CallApp),
    ("skype*", Denial::CallApp),
    ("com.skype.client", Denial::CallApp),
    ("microsoft.skypeapp_*", Denial::CallApp),
    ("webex*", Denial::CallApp),
    ("ciscocollabhost", Denial::CallApp),
    ("atmgr", Denial::CallApp),
    ("ableton live*", Denial::ProAudio),
    ("bitwig studio*", Denial::ProAudio),
    ("bitwig-studio", Denial::ProAudio),
    ("bitwigaudioengine*", Denial::ProAudio),
    ("com.bitwig.bitwigstudio", Denial::ProAudio),
    ("fl", Denial::ProAudio),
    ("fl64", Denial::ProAudio),
    ("protools", Denial::ProAudio),
    ("reaper", Denial::ProAudio),
    ("fm.reaper.reaper", Denial::ProAudio),
    ("studio one*", Denial::ProAudio),
    ("cubase*", Denial::ProAudio),
];

/// Why the ducking never lowers `app`: [`denial`], else a Linux or Windows id in [`NEVER_DUCKED`],
/// compared without regard to case; with `allow_calls`, call apps are lowered like any other.
pub fn duck_denial(app: &AppId, allow_calls: bool) -> Option<Denial> {
    denial(Some(app), allow_calls).or_else(|| {
        let name = match app.kind {
            AppIdKind::Bundle => return None,
            AppIdKind::Exe => app.exe_name()?,
            AppIdKind::Desktop | AppIdKind::Aumid => app.value.as_str(),
        }
        .to_lowercase();
        NEVER_DUCKED
            .iter()
            .find(|(listed, _)| match listed.strip_suffix('*') {
                Some(prefix) => name.starts_with(prefix),
                None => name == *listed,
            })
            .map(|(_, denial)| *denial)
            .filter(|denial| !(allow_calls && *denial == Denial::CallApp))
    })
}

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

/// What can make a failed start succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remedy {
    /// Time: the app's processes come back, an output device appears, the audio system answers
    /// again.
    Wait,
    /// The user, usually with a permission.
    User,
    /// Nothing in this run of Toolcrab.
    Nothing,
}

/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
pub fn remedy(error: &TapError) -> Remedy {
    match error {
        TapError::ProcessesGone | TapError::NoOutputDevice | TapError::Failed { .. } => {
            Remedy::Wait
        }
        TapError::Refused { .. }
        | TapError::NoMicrophoneAccess
        | TapError::MicrophoneAccessPending => Remedy::User,
        TapError::NoAudioThread => Remedy::Nothing,
    }
}

/// True for failures that can go away by themselves, which are retried with a backoff. The others
/// wait for the user's next change.
///
/// Decision record: `docs/adr/0037-audio-taps-and-settings.md`.
pub fn can_heal(error: &TapError) -> bool {
    remedy(error) == Remedy::Wait
}

/// The row an `app` argument means: an app id ([`AppRow::key`]) or an exact app name, both
/// case-insensitive. Only regular apps (with an owner) are matched by name; daemons only by id.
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

/// Whether `route`'s device is among `connected` (by UID); when not, why the route cannot be
/// applied.
pub fn route_connected(
    route: &Route,
    connected: &[toolcrab_platform::OutputDevice],
) -> Result<(), String> {
    if connected.iter().any(|device| device.uid == route.uid) {
        Ok(())
    } else {
        Err(format!("{} is not connected", route.name))
    }
}

/// The device an app's row shows for its chosen `route`: the chosen one, or the one it keeps
/// (`kept`, from its tap's meter) when it did not go there and that device is in `devices`.
pub(super) fn shown_output(
    route: Option<&Route>,
    kept: Option<String>,
    devices: &[toolcrab_platform::OutputDevice],
) -> Option<super::AppOutput> {
    let route = route?;
    let kept = kept.and_then(|uid| devices.iter().find(|device| device.uid == uid));
    let (uid, name) = match kept {
        Some(device) => (device.uid.clone(), device.name.clone()),
        None => (route.uid.clone(), route.name.clone()),
    };
    Some(super::AppOutput {
        connected: devices.iter().any(|device| device.uid == uid),
        uid,
        name,
    })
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
    /// `output` is the app's chosen device, not the default it follows; a tap made for the
    /// default is not asked to route, so it must be rebuilt when the default moves away.
    pub routed: bool,
}

/// One step to bring the taps in line with the settings.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Create {
        app: String,
        target: TapTarget,
        gain: f32,
        /// Only for the ducking (see [`Wanted::duck_only`]).
        duck_only: bool,
    },
    /// Remove the tap, then create it again for the new target.
    Rebuild {
        app: String,
        target: TapTarget,
        gain: f32,
        /// Only for the ducking (see [`Wanted::duck_only`]).
        duck_only: bool,
    },
    Destroy {
        app: String,
    },
    Gain {
        app: String,
        gain: f32,
    },
    /// The tap is no longer needed but stays at the app's default setting (see [`linger`]).
    Linger {
        app: String,
    },
}

/// The tap an app should have now.
#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
    pub target: TapTarget,
    pub gain: f32,
    /// The app's own setting and route need no tap; it is there only to lower the app.
    pub duck_only: bool,
}

/// The steps from the current taps to the wanted ones. `apps` maps the key ([`AppRow::key`]) of
/// each controllable app to its pids now; `failed` holds the targets whose tap could not start: no
/// tap is created for one while it is in there, unless the app's target changes. `routes` (see
/// [`active_routes`]) sends an app to another device; such an app is tapped even at 100 %, so its
/// sound can go there. `duck` lowers the apps (see [`wanted_taps`]).
pub fn plan(
    apps: &BTreeMap<String, Vec<Pid>>,
    settings: &BTreeMap<String, Setting>,
    routes: &BTreeMap<String, String>,
    taps: &BTreeMap<String, TapTarget>,
    failed: &BTreeMap<String, TapTarget>,
    output: Option<&str>,
    duck: &Duck,
) -> Vec<Action> {
    let wanted = wanted_taps(apps, settings, routes, taps, output, duck);
    let mut actions = Vec::new();
    for (app, current) in taps {
        match wanted.get(app) {
            Some(wanted) if wanted.target == *current => {
                actions.push(Action::Gain {
                    app: app.clone(),
                    gain: wanted.gain,
                });
            }
            Some(wanted) => {
                actions.push(Action::Rebuild {
                    app: app.clone(),
                    target: wanted.target.clone(),
                    gain: wanted.gain,
                    duck_only: wanted.duck_only,
                });
            }
            None => actions.push(Action::Destroy { app: app.clone() }),
        }
    }
    for (app, wanted) in &wanted {
        if !taps.contains_key(app) && failed.get(app) != Some(&wanted.target) {
            actions.push(Action::Create {
                app: app.clone(),
                target: wanted.target.clone(),
                gain: wanted.gain,
                duck_only: wanted.duck_only,
            });
        }
    }
    actions
}

/// How long a tap no longer needed stays once its app stopped playing (see [`linger`]).
pub const LINGER_HOLD: Duration = Duration::from_secs(1);

/// When each app was first seen not playing since it last played, at `now`; apps not in the
/// map play now. Only apps in `apps` are kept.
pub fn track_quiet(
    quiet_since: &mut BTreeMap<String, Instant>,
    apps: &BTreeMap<String, Vec<Pid>>,
    playing: &BTreeSet<String>,
    now: Instant,
) {
    quiet_since.retain(|app, _| apps.contains_key(app) && !playing.contains(app));
    for app in apps.keys().filter(|app| !playing.contains(*app)) {
        quiet_since.entry(app.clone()).or_insert(now);
    }
}

/// True while a tap no longer needed stays: its app plays (`quiet` is `None`) or stopped less than
/// [`LINGER_HOLD`] before `now`.
pub fn lingers(quiet: Option<Instant>, now: Instant) -> bool {
    quiet.is_none_or(|since| now < since + LINGER_HOLD)
}

/// When the tap of an app quiet since `quiet` stops lingering (`None`: it plays).
pub fn linger_end(quiet: Option<Instant>) -> Option<Instant> {
    quiet.map(|since| since + LINGER_HOLD)
}

/// Whether an app whose processes play to the devices `own`
/// ([`toolcrab_platform::AudioSource::own_outputs`]; empty: not known) plays elsewhere than to the
/// default `output` itself, so a tap towards `output` would move its sound.
pub fn plays_elsewhere(own: &[String], output: Option<&str>) -> bool {
    own.iter().any(|uid| Some(uid.as_str()) != output)
}

/// `actions` (from [`plan`]) where removing a tap while its app plays is heard: a tap no longer
/// needed stays ([`Action::Linger`], at the app's default setting) while [`lingers`] holds for its
/// app (`quiet_since`, see [`track_quiet`]), unless it would need rebuilding to stay (the app's
/// processes changed, it went, or the tap plays elsewhere than to the default `output`) or the app
/// itself plays elsewhere (`elsewhere`, see [`Duck::elsewhere`]): its sound goes back there.
pub fn linger(
    actions: Vec<Action>,
    apps: &BTreeMap<String, Vec<Pid>>,
    taps: &BTreeMap<String, TapTarget>,
    output: Option<&str>,
    elsewhere: &BTreeSet<String>,
    quiet_since: &BTreeMap<String, Instant>,
    now: Instant,
) -> Vec<Action> {
    let stays = |app: &str| {
        taps.get(app).is_some_and(|current| {
            !current.routed
                && Some(current.output.as_str()) == output
                && apps.get(app) == Some(&current.pids)
        }) && !elsewhere.contains(app)
            && lingers(quiet_since.get(app).copied(), now)
    };
    actions
        .into_iter()
        .map(|action| match action {
            Action::Destroy { app } if stays(&app) => Action::Linger { app },
            action => action,
        })
        .collect()
}

/// The tap each app should have now: apps whose setting does not play as the default
/// ([`Setting::plays_default`]) and routed ones (also at the default), while they run and have a
/// device to play to (see [`plan`] for the arguments). While `duck` is active, every other app that
/// plays or has a tap (`taps`) gets one too (not one that plays elsewhere itself,
/// [`Duck::elsewhere`]: a tap would move it), and each gain is lowered by its factor; music
/// production apps, Toolcrab and (unless [`Duck::calls`]) call apps are never lowered.
pub fn wanted_taps(
    apps: &BTreeMap<String, Vec<Pid>>,
    settings: &BTreeMap<String, Setting>,
    routes: &BTreeMap<String, String>,
    taps: &BTreeMap<String, TapTarget>,
    output: Option<&str>,
    duck: &Duck,
) -> BTreeMap<String, Wanted> {
    apps.iter()
        .filter(|(_, pids)| !pids.is_empty())
        .filter_map(|(app, pids)| {
            let ducked = duck.active && duckable(app, duck.calls);
            let (setting, duck_only) = match settings.get(app) {
                Some(setting) if !setting.plays_default() => (*setting, false),
                _ if routes.contains_key(app) => (Setting::default(), false),
                _ if ducked
                    && !duck.elsewhere.contains(app)
                    && (duck.playing.contains(app) || taps.contains_key(app)) =>
                {
                    (Setting::default(), true)
                }
                _ => return None,
            };
            let route = routes.get(app);
            let target = TapTarget {
                pids: pids.clone(),
                output: route.map(String::as_str).or(output)?.to_string(),
                routed: route.is_some(),
            };
            let gain = if ducked {
                ducked_gain(&setting, duck.factor)
            } else {
                setting.gain()
            };
            Some((
                app.clone(),
                Wanted {
                    target,
                    gain,
                    duck_only,
                },
            ))
        })
        .collect()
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

    fn level(volume: u16, muted: Option<bool>, before_zero: Option<u16>) -> Level {
        Level {
            volume,
            muted,
            before_zero,
        }
    }

    fn to(volume: u16) -> Change {
        Change::Volume {
            volume,
            start: None,
        }
    }

    #[test]
    fn reaching_zero_mutes_and_remembers_the_volume_before() {
        let at_zero = mute_at_zero(level(40, Some(false), None), to(0), Some(100));
        assert_eq!(at_zero, level(0, Some(true), Some(40)));
        assert_eq!(
            mute_at_zero(level(40, Some(true), None), to(0), None),
            level(0, Some(true), Some(40)),
            "already muted"
        );
        assert_eq!(
            mute_at_zero(at_zero, to(0), None),
            at_zero,
            "0 again keeps what was remembered"
        );
        assert_eq!(
            mute_at_zero(level(3, Some(false), None), drag(0, 70, None), None),
            level(0, Some(true), Some(70)),
            "a drag remembers where it began"
        );
        assert_eq!(
            mute_at_zero(level(0, Some(true), Some(55)), drag(0, 0, Some(55)), None),
            level(0, Some(true), Some(55)),
            "a drag that began at 0 keeps the older volume"
        );
    }

    fn drag(volume: u16, start: u16, before_zero: Option<u16>) -> Change {
        Change::Volume {
            volume,
            start: Some(level(start, Some(start == 0), before_zero)),
        }
    }

    /// The row after each step of one slider drag from `start`.
    fn dragged(start: Level, steps: &[u16]) -> Level {
        steps.iter().fold(start, |row, &volume| {
            let change = Change::Volume {
                volume,
                start: Some(start),
            };
            mute_at_zero(row, change, None)
        })
    }

    #[test]
    fn a_drag_that_ends_at_zero_remembers_the_volume_before_the_drag() {
        assert_eq!(
            dragged(level(60, Some(false), None), &[30, 3, 0]),
            level(0, Some(true), Some(60))
        );
        assert_eq!(
            dragged(level(60, Some(false), None), &[3, 0, 3, 0]),
            level(0, Some(true), Some(60)),
            "back and forth over 0"
        );
        assert_eq!(
            dragged(level(60, Some(false), None), &[0, 20]),
            level(20, Some(false), None),
            "ending above 0 forgets"
        );
    }

    #[test]
    fn a_drag_from_zero_that_ends_at_zero_keeps_the_memory_it_began_with() {
        let at_zero = level(0, Some(true), Some(40));
        assert_eq!(dragged(at_zero, &[3, 0]), level(0, Some(true), Some(40)));
        assert_eq!(
            dragged(at_zero, &[3, 10, 0]).before_zero,
            Some(40),
            "several steps above 0"
        );
        let app = Setting::new(40, false)
            .changed(to(0))
            .changed(drag(3, 0, Some(40)))
            .changed(drag(0, 0, Some(40)));
        assert_eq!(
            app.changed(Change::Mute(false)).volume,
            40,
            "an app's unmute brings back 40, not 100"
        );
    }

    #[test]
    fn a_volume_above_zero_unmutes_whoever_muted() {
        assert_eq!(
            mute_at_zero(level(0, Some(true), Some(40)), to(25), Some(100)),
            level(25, Some(false), None)
        );
        assert_eq!(
            mute_at_zero(level(60, Some(true), None), to(65), None),
            level(65, Some(false), None),
            "a mute from the button at a volume above 0"
        );
        assert_eq!(
            mute_at_zero(level(60, Some(false), None), to(65), None),
            level(65, Some(false), None)
        );
    }

    #[test]
    fn unmuting_at_zero_brings_back_the_volume_before() {
        assert_eq!(
            mute_at_zero(
                level(0, Some(true), Some(40)),
                Change::Mute(false),
                Some(100)
            ),
            level(40, Some(false), None)
        );
        assert_eq!(
            mute_at_zero(level(0, Some(true), None), Change::Mute(false), Some(100)),
            level(100, Some(false), None),
            "nothing remembered: the fallback"
        );
        assert_eq!(
            mute_at_zero(level(0, Some(true), None), Change::Mute(false), None),
            level(0, Some(false), None),
            "no fallback: left at 0"
        );
        assert_eq!(
            mute_at_zero(
                level(30, Some(true), Some(80)),
                Change::Mute(false),
                Some(100)
            ),
            level(30, Some(false), Some(80)),
            "above 0 only the mute changes"
        );
    }

    #[test]
    fn muting_keeps_the_volume() {
        for volume in [0, 30, 150] {
            assert_eq!(
                mute_at_zero(level(volume, Some(false), None), Change::Mute(true), None),
                level(volume, Some(true), None)
            );
        }
    }

    #[test]
    fn a_row_without_mute_control_only_gets_its_volume() {
        assert_eq!(
            mute_at_zero(level(40, None, None), to(0), None),
            level(0, None, Some(40))
        );
        assert_eq!(
            mute_at_zero(level(0, None, Some(40)), to(10), None),
            level(10, None, None)
        );
        assert_eq!(
            mute_at_zero(level(0, None, Some(40)), Change::Mute(true), None),
            level(0, None, Some(40))
        );
    }

    #[test]
    fn a_setting_follows_the_rule_and_keeps_its_balance() {
        let setting = Setting::new(60, false).with_balance(-30);
        let silent = setting.changed(to(0));
        assert_eq!((silent.volume, silent.muted), (0, true));
        assert_eq!(silent.balance, -30);
        let back = silent.changed(Change::Mute(false));
        assert_eq!(back, setting, "unmuted at 60 % again");
        let old_file = Setting::new(0, true);
        assert_eq!(
            old_file.changed(Change::Mute(false)),
            Setting::default(),
            "nothing remembered: 100 %"
        );
        assert_eq!(setting.changed(to(250)).volume, MAX_VOLUME);
        assert!(
            Setting::new(0, false).changed(to(100)).is_default(),
            "an older file's 0 % unmuted"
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
    fn a_tap_is_needed_off_100_percent_off_centre_or_not_flat() {
        for volume in [0, 1, 50, 99, 100, 101, 200] {
            for balance in [-100, -5, 0, 5, 100] {
                for preset in [EqPreset::Flat, EqPreset::Rock, EqPreset::Vocal] {
                    let setting = Setting::new(volume, false)
                        .with_balance(balance)
                        .with_equalizer(preset);
                    let needs_tap = volume != 100 || balance != 0 || preset != EqPreset::Flat;
                    let case = format!("{volume}% {balance} {preset:?}");
                    assert_eq!(!setting.plays_default(), needs_tap, "{case}");
                    assert!(!setting.is_default(), "an own choice is remembered: {case}");
                }
            }
        }
        for preset in EqPreset::ALL {
            let setting = Setting::default().with_equalizer(preset);
            assert_eq!(
                setting.plays_default(),
                preset == EqPreset::Flat,
                "{preset:?}"
            );
            assert!(!setting.is_default(), "an own {preset:?} is remembered");
            assert!(
                setting.following().is_default(),
                "{preset:?}, following again"
            );
        }
        let snapped = Setting::new(100, false).with_balance(4);
        assert!(snapped.plays_default(), "snapped to the centre");
        assert!(snapped.is_default(), "snapped to the centre");
        let mut curve = [0; BANDS];
        curve[0] = 3;
        let kept = Setting::default()
            .with_equalizer_curve(curve)
            .with_equalizer(EqPreset::Flat);
        assert!(
            kept.plays_default() && !kept.is_default(),
            "kept under Flat"
        );
        let flat_custom = Setting::default().with_equalizer_curve([0; BANDS]);
        assert!(flat_custom.plays_default(), "a flat custom curve");
        assert_eq!(flat_custom.equalizer, Some(EqChoice::Custom));
        assert!(!flat_custom.is_default(), "Custom is remembered");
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
        let silent = Setting::new(60, false).changed(to(0));
        assert_eq!(silent.with_volume(0).before_zero, Some(60));
        assert_eq!(
            silent.with_volume(30).before_zero,
            None,
            "no volume before 0 above 0"
        );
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
    fn a_failure_heals_unless_it_needs_the_user_or_a_restart() {
        let mut cases = vec![
            (TapError::ProcessesGone, Remedy::Wait),
            (TapError::NoOutputDevice, Remedy::Wait),
            (TapError::NoMicrophoneAccess, Remedy::User),
            (TapError::MicrophoneAccessPending, Remedy::User),
            (TapError::NoAudioThread, Remedy::Nothing),
        ];
        for status in [0, 1, 111, i32::MIN] {
            let step = "read the app's streams";
            cases.push((TapError::Failed { step, status }, Remedy::Wait));
            cases.push((TapError::Refused { step, status }, Remedy::User));
        }
        for (error, wanted) in cases {
            assert_eq!(remedy(&error), wanted, "{error:?}");
            assert_eq!(can_heal(&error), wanted == Remedy::Wait, "{error:?}");
        }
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

    #[test]
    fn the_ducking_knows_call_and_music_production_apps_by_their_linux_and_windows_ids() {
        let ducking = |app: &str| duck_denial(&AppId::parse(app), false);
        for app in [
            "desktop:us.zoom.Zoom",
            "desktop:Zoom",
            "desktop:zoom-client_zoom-client",
            "exe:/opt/zoom/zoom",
            r"exe:C:\Users\a\AppData\Roaming\Zoom\bin\Zoom.exe",
            r"exe:C:\Users\a\AppData\Local\Microsoft\WindowsApps\ms-teams.exe",
            "aumid:MSTeams_8wekyb3d8bbwe!MSTeams",
            "desktop:com.github.IsmaelMartinez.teams_for_linux",
            "desktop:teams-for-linux",
            "desktop:com.discordapp.Discord",
            "desktop:com.discordapp.DiscordCanary",
            "exe:/usr/share/discord/Discord",
            r"exe:C:\Users\a\AppData\Local\DiscordPTB\app-1.0\DiscordPTB.exe",
            "desktop:skypeforlinux",
            "desktop:com.skype.Client",
            "aumid:Microsoft.SkypeApp_kzf8qxf38zg5c!App",
            "desktop:webex",
            r"exe:C:\Program Files\Cisco Spark\CiscoCollabHost.exe",
            "us.zoom.xos",
        ] {
            assert_eq!(ducking(app), Some(Denial::CallApp), "{app}");
        }
        for app in [
            r"exe:C:\ProgramData\Ableton\Live 12 Suite\Program\Ableton Live 12 Suite.exe",
            r"exe:C:\Program Files\Bitwig Studio\5.2\Bitwig Studio.exe",
            r"exe:C:\Program Files\Bitwig Studio\5.2\bin\BitwigAudioEngine-X64.exe",
            "desktop:com.bitwig.BitwigStudio",
            "desktop:bitwig-studio",
            r"exe:C:\Program Files\Image-Line\FL Studio 2024\FL64.exe",
            r"exe:C:\Program Files\Avid\Pro Tools\ProTools.exe",
            "desktop:fm.reaper.Reaper",
            "exe:/opt/REAPER/reaper",
            r"exe:C:\Program Files\PreSonus\Studio One 6\Studio One.exe",
            r"exe:C:\Program Files\Steinberg\Cubase 14\Cubase14.exe",
            "com.apple.logic10",
        ] {
            assert_eq!(ducking(app), Some(Denial::ProAudio), "{app}");
        }
        for app in [
            "exe:/usr/bin/mpv",
            "exe:/usr/bin/zoomit",
            "exe:/usr/bin/flameshot",
            "desktop:org.mozilla.firefox",
            "desktop:us.zoom",
            "zoom",
            "desktop:",
            "exe:",
            r"exe:C:\Program Files\Spotify\Spotify.exe",
            "com.spotify.client",
        ] {
            assert_eq!(ducking(app), None, "{app}");
        }
        assert_eq!(
            ducking("org.toolcrab.Toolcrab"),
            Some(Denial::Toolcrab),
            "the bundle list too"
        );
        for (listed, _) in NEVER_DUCKED {
            assert!(
                !listed.is_empty() && listed.to_lowercase() == *listed,
                "{listed}"
            );
        }
        assert_eq!(
            denial(Some(&AppId::parse("desktop:us.zoom.Zoom")), false),
            None,
            "the user may still control it"
        );
    }

    #[test]
    fn allowing_calls_lets_the_ducking_lower_every_call_app_and_nothing_else() {
        let allowed = |app: &str| duck_denial(&AppId::parse(app), true);
        for (bundle_id, listed) in NEVER_CONTROLLED {
            let want = (*listed != Denial::CallApp).then_some(*listed);
            assert_eq!(allowed(bundle_id), want, "{bundle_id}");
        }
        for (listed, why) in NEVER_DUCKED {
            let id = format!("desktop:{}", listed.trim_end_matches('*'));
            let want = (*why != Denial::CallApp).then_some(*why);
            assert_eq!(allowed(&id), want, "{id}");
            assert_eq!(duck_denial(&AppId::parse(&id), false), Some(*why), "{id}");
        }
        for app in [
            "exe:/opt/zoom/zoom",
            r"exe:C:\Users\a\AppData\Local\DiscordPTB\app-1.0\DiscordPTB.exe",
            "aumid:MSTeams_8wekyb3d8bbwe!MSTeams",
            "com.microsoft.teams2",
        ] {
            assert_eq!(allowed(app), None, "{app}");
        }
        assert_eq!(allowed("org.toolcrab.Toolcrab"), Some(Denial::Toolcrab));
        assert_eq!(allowed("exe:/opt/REAPER/reaper"), Some(Denial::ProAudio));
        assert_eq!(allowed("com.spotify.client"), None);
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
    fn a_route_is_connected_only_while_a_device_has_its_uid() {
        let desk = Route {
            uid: "desk".into(),
            name: "Desk".into(),
        };
        let connected = [device("speakers", "Speakers"), device("desk", "Desk 2")];
        assert_eq!(
            route_connected(&desk, &connected),
            Ok(()),
            "renamed: same device"
        );
        assert_eq!(
            route_connected(&desk, &connected[..1]),
            Err("Desk is not connected".to_string()),
            "gone, though another output plays"
        );
        assert_eq!(
            route_connected(&desk, &[device("other", "Desk")]),
            Err("Desk is not connected".to_string()),
            "the same name is another device"
        );
        assert!(route_connected(&desk, &[]).is_err(), "no devices");
    }

    #[test]
    fn a_row_shows_the_chosen_device_unless_the_app_kept_its_own() {
        use crate::service::AppOutput;
        let devices = [device("speakers", "Speakers"), device("desk", "Desk")];
        let shown = |uid: &str, name: &str, connected: bool| {
            Some(AppOutput {
                uid: uid.into(),
                name: name.into(),
                connected,
            })
        };
        assert_eq!(shown_output(None, None, &devices), None, "no choice");
        assert_eq!(
            shown_output(None, Some("speakers".into()), &devices),
            None,
            "no choice: the row follows the default"
        );
        assert_eq!(
            shown_output(Some(&route("desk")), None, &devices),
            shown("desk", "desk name", true)
        );
        assert_eq!(
            shown_output(Some(&route("gone")), None, &devices),
            shown("gone", "gone name", false)
        );
        assert_eq!(
            shown_output(Some(&route("desk")), Some("speakers".into()), &devices),
            shown("speakers", "Speakers", true),
            "the app stayed on its own device"
        );
        assert_eq!(
            shown_output(Some(&route("desk")), Some("unplugged".into()), &devices),
            shown("desk", "desk name", true),
            "the device it kept is gone: the row shows the choice"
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
                Some("out"),
                &Duck::NONE
            ),
            [Action::Create {
                app: "a".into(),
                target: routed(&[1], "desk"),
                gain: 1.0,
                duck_only: false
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
            &Duck::NONE,
        );
        assert_eq!(actions.len(), 2, "two apps to two devices");
        assert!(actions.contains(&Action::Create {
            app: "b".into(),
            target: routed(&[2], "tv"),
            gain: Setting::new(50, false).gain(),
            duck_only: false
        }));
    }

    #[test]
    fn a_route_that_goes_rebuilds_to_the_default_or_removes_the_tap() {
        let apps = map(&[("a", pids_of(&[1])), ("b", pids_of(&[2]))]);
        let taps = map(&[("a", routed(&[1], "desk")), ("b", routed(&[2], "desk"))]);
        let settings = map(&[("b", Setting::new(50, false))]);
        let actions = plan(
            &apps,
            &settings,
            &BTreeMap::new(),
            &taps,
            &BTreeMap::new(),
            Some("out"),
            &Duck::NONE,
        );
        assert!(
            actions.contains(&Action::Destroy { app: "a".into() }),
            "100 %: no tap needed"
        );
        assert!(
            actions.contains(&Action::Rebuild {
                app: "b".into(),
                target: target(&[2], "out"),
                gain: Setting::new(50, false).gain(),
                duck_only: false
            }),
            "a volume keeps its tap, now on the default"
        );
    }

    #[test]
    fn a_route_to_the_old_default_is_made_when_the_default_moves() {
        let apps = map(&[("a", pids_of(&[1]))]);
        let settings = map(&[("a", Setting::new(50, false))]);
        let saved = map(&[("a", route("desk"))]);
        let connected = [device("desk", "Desk"), device("tv", "TV")];
        let gain = Setting::new(50, false).gain();
        let plan_on = |default: &str, taps: &BTreeMap<String, TapTarget>| {
            let routes = active_routes(&saved, &connected, Some(default), &BTreeMap::new());
            plan(
                &apps,
                &settings,
                &routes,
                taps,
                &BTreeMap::new(),
                Some(default),
                &Duck::NONE,
            )
        };
        let on_desk = plan_on("desk", &BTreeMap::new());
        assert_eq!(
            on_desk,
            [Action::Create {
                app: "a".into(),
                target: target(&[1], "desk"),
                gain,
                duck_only: false
            }],
            "the chosen device is the default: the tap follows the default"
        );
        let taps = map(&[("a", target(&[1], "desk"))]);
        assert_eq!(
            plan_on("tv", &taps),
            [Action::Rebuild {
                app: "a".into(),
                target: routed(&[1], "desk"),
                gain,
                duck_only: false
            }],
            "the default moved away: now a route to the chosen device"
        );
        let taps = map(&[("a", routed(&[1], "desk"))]);
        assert_eq!(
            plan_on("desk", &taps),
            [Action::Rebuild {
                app: "a".into(),
                target: target(&[1], "desk"),
                gain,
                duck_only: false
            }],
            "the default came back: one more rebuild"
        );
        assert_eq!(
            plan_on("tv", &map(&[("a", routed(&[1], "desk"))])),
            [Action::Gain {
                app: "a".into(),
                gain
            }]
        );
    }

    #[test]
    fn device_volumes_round_to_whole_percents() {
        assert_eq!(device_percent(0.0), 0);
        assert_eq!(device_percent(0.454), 45);
        assert_eq!(device_percent(0.455), 46);
        assert_eq!(device_percent(1.0), 100);
        assert_eq!(device_percent(1.7), 100);
        assert_eq!(device_percent(-0.3), 0);
        assert_eq!(device_percent(f32::NAN), 0);
    }

    fn pids_of(raw: &[u32]) -> Vec<Pid> {
        raw.iter().copied().map(Pid).collect()
    }

    fn target(pids: &[u32], output: &str) -> TapTarget {
        TapTarget {
            pids: pids_of(pids),
            output: output.into(),
            routed: false,
        }
    }

    fn routed(pids: &[u32], output: &str) -> TapTarget {
        TapTarget {
            routed: true,
            ..target(pids, output)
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
                Some("out"),
                &Duck::NONE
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
                Some("out"),
                &Duck::NONE
            ),
            []
        );
    }

    #[test]
    fn an_equalizer_preset_alone_keeps_a_tap_and_flat_lets_it_go() {
        let apps = map(&[("a", pids_of(&[1]))]);
        let plan_with = |setting: Setting, taps: &BTreeMap<String, TapTarget>| {
            plan(
                &apps,
                &map(&[("a", setting)]),
                &BTreeMap::new(),
                taps,
                &BTreeMap::new(),
                Some("out"),
                &Duck::NONE,
            )
        };
        let rock = Setting::default().with_equalizer(EqPreset::Rock);
        assert_eq!(
            plan_with(rock, &BTreeMap::new()),
            [Action::Create {
                app: "a".into(),
                target: target(&[1], "out"),
                gain: 1.0,
                duck_only: false
            }]
        );
        let running = map(&[("a", target(&[1], "out"))]);
        assert_eq!(
            plan_with(rock.with_equalizer(EqPreset::Jazz), &running),
            [Action::Gain {
                app: "a".into(),
                gain: 1.0
            }],
            "another preset keeps the tap as it is"
        );
        assert_eq!(
            plan_with(rock.with_equalizer(EqPreset::Flat), &running),
            [Action::Destroy { app: "a".into() }],
            "back to flat: no longer needed"
        );
    }

    #[test]
    fn a_band_edit_starts_from_the_playing_curve_and_moves_one_band() {
        let rock = Setting::new(80, true)
            .with_balance(-40)
            .with_equalizer(EqPreset::Rock);
        let edited = rock.with_equalizer_band(0, -3, EqSetting::default());
        assert_eq!(edited.equalizer, Some(EqChoice::Custom));
        assert_eq!(edited.equalizer_custom, [-3, 4, 3, 1, -1, -1, 1, 3, 4, 5]);
        assert_eq!(
            (edited.volume, edited.muted, edited.balance),
            (80, true, -40),
            "the rest stays"
        );
        let edited = edited.with_equalizer_band(9, 2, EqSetting::default());
        assert_eq!(edited.equalizer_custom, [-3, 4, 3, 1, -1, -1, 1, 3, 4, 2]);
        let kept = edited.with_equalizer(EqPreset::Vocal);
        assert_eq!(
            kept.equalizer_custom, edited.equalizer_custom,
            "kept under a preset"
        );
        assert_eq!(kept.equalizer_bands(), [-2, -2, -1, 1, 3, 4, 4, 2, 0, -1]);
        assert_eq!(
            kept.with_equalizer_band(5, 0, EqSetting::default())
                .equalizer_custom,
            [-2, -2, -1, 1, 3, 0, 4, 2, 0, -1],
            "a new edit under a preset starts from that preset, not the kept curve"
        );
        for (db, stored) in [
            (-12, -12),
            (12, 12),
            (-13, -12),
            (13, 12),
            (0, 0),
            (i64::MIN, -12),
            (i64::MAX, 12),
        ] {
            let edited = Setting::default().with_equalizer_band(4, db, EqSetting::default());
            assert_eq!(edited.equalizer_custom[4], stored, "{db}");
            assert_eq!(
                edited.equalizer_curve().bands[4].unwrap().db,
                f32::from(stored)
            );
        }
        let wild = [i64::MIN, -13, -12, -1, 0, 1, 12, 13, i64::MAX, 5];
        assert_eq!(
            Setting::default()
                .with_equalizer_curve(wild)
                .equalizer_custom,
            [-12, -12, -12, -1, 0, 1, 12, 12, 12, 5]
        );
    }

    #[test]
    fn the_custom_curve_and_the_points_are_kept_side_by_side() {
        let points = crate::service::points::tests::points(&[(100.0, 3.0), (2500.0, -4.0)]);
        let curve = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let kept = |setting: Setting| (setting.equalizer_custom, setting.equalizer_points);
        let custom = Setting::default()
            .with_equalizer(EqPreset::Rock)
            .with_equalizer_curve(curve);
        let both = custom.with_equalizer_points(points);
        let wanted = (curve.map(|db| db as i8), points);
        assert_eq!(both.equalizer, Some(EqChoice::Points));
        assert_eq!(both.equalizer_curve(), points.curve());
        assert_eq!(both.equalizer_bands(), [0; BANDS]);
        for choice in [
            EqChoice::Custom,
            EqPreset::Rock.into(),
            EqChoice::Points,
            EqChoice::Custom,
        ] {
            let chosen = both.with_equalizer(choice);
            assert_eq!(kept(chosen), wanted, "{choice:?}");
            assert_eq!(chosen.equalizer, Some(choice));
        }
        assert_eq!(kept(both.following()), wanted);
        assert_eq!(kept(both.with_equalizer_curve(curve)), wanted);
        let moved = both.with_equalizer_band(0, 12, EqSetting::default());
        assert_eq!(moved.equalizer, Some(EqChoice::Custom));
        assert_eq!(
            moved.equalizer_custom,
            [12, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            "from points, the kept curve with one band moved"
        );
        assert_eq!(moved.equalizer_points, points);
        let master = EqSetting::default()
            .with_curve([5; BANDS])
            .with_points(points);
        assert_eq!(
            master.with_band(1, 0).custom,
            [5, 0, 5, 5, 5, 5, 5, 5, 5, 5]
        );
        assert_eq!(master.with_band(1, 0).points, points);
        assert_eq!(
            both.following()
                .with_equalizer_band(0, 12, master)
                .equalizer_custom,
            [12, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            "under a master's points, the app's own kept curve"
        );
    }

    #[test]
    fn the_equalizer_choices_are_offered_by_the_ids_commands_take() {
        let ids = EqChoice::ids();
        assert_eq!(ids.len(), EqPreset::ALL.len() + 2);
        for (id, preset) in ids.iter().zip(EqPreset::ALL) {
            assert_eq!(EqChoice::from_id(id), Some(EqChoice::Preset(preset)));
        }
        assert_eq!(ids[EqPreset::ALL.len()..], ["custom", "points"]);
        for id in ids {
            assert_eq!(EqChoice::from_id(id).unwrap().id(), id);
        }
        for unknown in ["", "Points", "point", "default"] {
            assert_eq!(EqChoice::from_id(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn points_play_only_while_they_are_chosen() {
        let points = crate::service::points::tests::points(&[(100.0, 3.0), (2500.0, -4.0)]);
        let master = EqSetting::default().with_points(points);
        let app = Setting::default().with_equalizer_points(points);
        assert_eq!(master.playing_points(), points);
        assert_eq!(app.playing_points(), points);
        for other in [
            EqPreset::Flat.into(),
            EqPreset::Rock.into(),
            EqChoice::Custom,
        ] {
            assert!(
                master.with_choice(other).playing_points().is_empty(),
                "{other:?}"
            );
            assert!(
                app.with_equalizer(other).playing_points().is_empty(),
                "{other:?}"
            );
        }
        let follower = app.following();
        assert!(follower.playing_points().is_empty());
        assert_eq!(follower.resolved(master).playing_points(), points);
    }

    #[test]
    fn removing_the_points_leaves_the_rest_and_what_plays() {
        let points = crate::service::points::tests::points(&[(100.0, 3.0), (2500.0, -4.0)]);
        let curve = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let kept_curve = curve.map(|db| db as i8);
        let master = EqSetting::default().with_curve(curve).with_points(points);
        let app = Setting::new(150, true)
            .with_balance(-40)
            .with_equalizer_curve(curve)
            .with_equalizer_points(points);
        for choice in [EqPreset::Rock.into(), EqChoice::Custom, EqChoice::Points] {
            let before = master.with_choice(choice);
            let after = before.without_points();
            assert!(after.points.is_empty(), "{choice:?}");
            assert_eq!((after.choice, after.custom), (choice, kept_curve));
            assert_eq!(after.without_points(), after, "nothing left to remove");

            let own = app.with_equalizer(choice).without_equalizer_points();
            assert!(own.equalizer_points.is_empty(), "{choice:?}");
            assert_eq!(
                (own.equalizer, own.equalizer_custom),
                (Some(choice), kept_curve)
            );
            assert_eq!((own.volume, own.muted, own.balance), (150, true, -40));

            if choice == EqChoice::Points {
                assert!(after.curve().is_flat());
                assert!(own.equalizer_curve().is_flat());
            } else {
                assert_eq!(after.curve(), before.curve(), "{choice:?}");
                assert_eq!(own.equalizer_curve(), before.curve(), "{choice:?}");
            }
        }
        let follower = app.following().without_equalizer_points();
        assert_eq!(follower.equalizer, None, "still follows");
        assert!(follower.equalizer_points.is_empty());
    }

    #[test]
    fn points_need_a_tap_only_while_one_is_heard() {
        use crate::service::points::tests::points;
        let heard = Setting::default().with_equalizer_points(points(&[(100.0, 0.5)]));
        assert!(!heard.plays_default());
        for silent in [
            Setting::default().with_equalizer_points(points(&[])),
            Setting::default().with_equalizer_points(points(&[(100.0, 0.0)])),
            heard.with_equalizer(EqPreset::Flat),
            heard.following(),
        ] {
            assert!(silent.plays_default(), "{silent:?}");
            assert!(!silent.is_default(), "remembered: {silent:?}");
        }
    }

    #[test]
    fn a_following_app_plays_the_master_and_an_own_choice_replaces_it() {
        let mut curve = [0; BANDS];
        curve[2] = 6;
        let rock = EqSetting::default().with_choice(EqPreset::Rock);
        let masters = [
            ("flat", EqSetting::default()),
            ("rock", rock),
            ("custom", EqSetting::default().with_curve(curve)),
            (
                "kept under flat",
                EqSetting::default()
                    .with_curve(curve)
                    .with_choice(EqPreset::Flat),
            ),
        ];
        let rounded = |preset: EqPreset| preset.gains().0.map(|db| band_db(db.round() as i64));
        for (name, master) in masters {
            let follows = Setting::default().resolved(master);
            assert_eq!(follows.equalizer_bands(), master.bands(), "{name}");
            assert_eq!(follows.equalizer_curve(), master.curve(), "{name}");
            let flat = master.curve().is_flat();
            assert_eq!(
                follows.plays_default(),
                flat,
                "{name}: a tap only for a curve"
            );
            let own_flat = Setting::default()
                .with_equalizer(EqPreset::Flat)
                .resolved(master);
            assert!(
                own_flat.plays_default(),
                "{name}: an own flat replaces the master"
            );
            assert!(follows.keeps_own_volume(), "{name}: a curve is no volume");
            assert!(own_flat.keeps_own_volume(), "{name}");
            let own_pop = Setting::new(70, false)
                .with_equalizer(EqPreset::Pop)
                .resolved(master);
            assert!(!own_pop.keeps_own_volume(), "{name}: 70 %");
            for (volume, muted, keeps) in [
                (99, false, false),
                (100, false, true),
                (101, false, false),
                (100, true, false),
            ] {
                let set = Setting::new(volume, muted).resolved(master);
                assert_eq!(set.keeps_own_volume(), keeps, "{name}: {volume} {muted}");
            }
            assert_eq!(own_pop.equalizer_bands(), rounded(EqPreset::Pop), "{name}");
            assert_eq!(own_pop.volume, 70, "{name}: the rest stays");
            let own_custom = Setting::default()
                .with_equalizer_curve([1; BANDS])
                .resolved(master);
            assert_eq!(
                own_custom.equalizer_bands(),
                [1; BANDS],
                "{name}: never stacked"
            );
        }
        let kept = Setting::default()
            .with_equalizer_curve([2; BANDS])
            .following();
        assert_eq!(kept.equalizer, None);
        assert_eq!(kept.equalizer_custom, [2; BANDS], "the own curve is kept");
        assert!(kept.resolved(EqSetting::default()).plays_default());
        assert_eq!(
            kept.resolved(rock).equalizer_bands(),
            rounded(EqPreset::Rock)
        );
        assert_eq!(
            kept.with_equalizer(EqChoice::Custom)
                .resolved(rock)
                .equalizer_bands(),
            [2; BANDS],
            "back to its own curve"
        );
    }

    #[test]
    fn a_master_curve_taps_every_following_app_and_a_flat_master_none() {
        let apps = map(&[
            ("a", pids_of(&[1])),
            ("b", pids_of(&[2])),
            ("c", pids_of(&[3])),
        ]);
        let stored = map(&[
            ("b", Setting::default().with_equalizer(EqPreset::Flat)),
            ("c", Setting::new(50, false)),
        ]);
        let resolved = |master: EqSetting| -> BTreeMap<String, Setting> {
            apps.keys()
                .map(|app| {
                    let setting = stored.get(app).copied().unwrap_or_default();
                    (app.clone(), setting.resolved(master))
                })
                .collect()
        };
        let wanted = |master: EqSetting| -> Vec<String> {
            wanted_taps(
                &apps,
                &resolved(master),
                &BTreeMap::new(),
                &BTreeMap::new(),
                Some("out"),
                &Duck::NONE,
            )
            .into_keys()
            .collect()
        };
        assert_eq!(wanted(EqSetting::default()), ["c"], "flat: only the volume");
        assert_eq!(
            wanted(EqSetting::default().with_curve([0; BANDS])),
            ["c"],
            "a flat custom master"
        );
        assert_eq!(
            wanted(EqSetting::default().with_choice(EqPreset::Vocal)),
            ["a", "c"],
            "the app without a setting follows; the own flat does not"
        );
    }

    #[test]
    fn a_band_moved_while_following_starts_from_the_master_curve() {
        let mut curve = [0; BANDS];
        curve[9] = -4;
        let master = EqSetting::default()
            .with_curve(curve)
            .with_choice(EqPreset::Jazz);
        let jazz = master.bands();
        let moved = Setting::new(60, false).with_equalizer_band(0, 5, master);
        assert_eq!(moved.equalizer, Some(EqChoice::Custom));
        let mut expected = jazz;
        expected[0] = 5;
        assert_eq!(
            moved.equalizer_custom, expected,
            "the preset that plays, not the kept curve"
        );
        assert_eq!(moved.volume, 60);
        let master_custom = master.with_choice(EqChoice::Custom);
        let moved = Setting::default().with_equalizer_band(5, 2, master_custom);
        let mut expected = master_custom.custom;
        expected[5] = 2;
        assert_eq!(moved.equalizer_custom, expected, "the master's own curve");
        let own = Setting::default().with_equalizer(EqPreset::Rock);
        assert_eq!(
            own.with_equalizer_band(1, 0, master).equalizer_custom,
            own.with_equalizer_band(1, 0, EqSetting::default())
                .equalizer_custom,
            "an own choice ignores the master"
        );
        let edited = master.with_band(9, 99);
        assert_eq!(edited.choice, EqChoice::Custom);
        let mut expected = jazz;
        expected[9] = 12;
        assert_eq!(
            edited.custom, expected,
            "the master under a preset, clamped"
        );
    }

    #[test]
    fn only_a_playing_curve_wants_a_tap_but_a_kept_one_is_remembered() {
        let mut one = [0; BANDS];
        one[3] = 1;
        let custom = Setting::default().with_equalizer_curve(one);
        assert!(
            !custom.plays_default() && !custom.is_default(),
            "custom, not flat"
        );
        let zeros = Setting::default().with_equalizer_curve([0; BANDS]);
        assert!(zeros.plays_default(), "custom but flat");
        assert!(!zeros.is_default(), "the custom choice is remembered");
        let kept = custom.with_equalizer(EqPreset::Flat);
        assert!(kept.plays_default(), "a kept curve under Flat plays flat");
        assert!(!kept.is_default(), "but is remembered");
        assert!(!custom.with_equalizer(EqPreset::Pop).plays_default());
        assert!(
            !Setting::new(99, false)
                .with_equalizer_curve([0; BANDS])
                .plays_default()
        );
        for (setting, wants) in [(custom, true), (zeros, false), (kept, false)] {
            let wanted = wanted_taps(
                &map(&[("a", pids_of(&[1]))]),
                &map(&[("a", setting)]),
                &BTreeMap::new(),
                &BTreeMap::new(),
                Some("out"),
                &Duck::NONE,
            );
            assert_eq!(wanted.contains_key("a"), wants, "{setting:?}");
        }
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
                Some("out"),
                &Duck::NONE
            ),
            [Action::Create {
                app: "a".into(),
                target: target(&[1, 2], "out"),
                gain: Setting::new(20, false).gain(),
                duck_only: false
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
                Some("out"),
                &Duck::NONE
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
                Some("out"),
                &Duck::NONE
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
                None,
                &Duck::NONE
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
                Some("out"),
                &Duck::NONE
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
                    Some("out"),
                    &Duck::NONE
                ),
                [Action::Rebuild {
                    app: "a".into(),
                    target: target(pids, "out"),
                    gain: 0.25,
                    duck_only: false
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
                Some("headphones"),
                &Duck::NONE
            ),
            [
                Action::Rebuild {
                    app: "a".into(),
                    target: target(&[1], "headphones"),
                    gain: 0.25,
                    duck_only: false
                },
                Action::Rebuild {
                    app: "b".into(),
                    target: target(&[2], "headphones"),
                    gain: 0.0,
                    duck_only: false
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
                Some("out"),
                &Duck::NONE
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
                Some("out"),
                &Duck::NONE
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
                Some("out"),
                &Duck::NONE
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
                Some("out"),
                &Duck::NONE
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
                Some("other"),
                &Duck::NONE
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
                Some("out"),
                &Duck::NONE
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
                Some("out"),
                &Duck::NONE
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
                    gain: 0.0,
                    duck_only: false
                },
            ]
        );
    }

    use super::super::meters::{
        FailedStart, RETRY_FIRST, keep_wanted, next_retry, record_failure, waiting_targets,
    };
    use std::time::{Duration, Instant};

    /// Failures recorded at `now`, kept as `Controller::reconcile` keeps them afterwards.
    fn kept(
        failed: &[(&str, TapTarget)],
        apps: &BTreeMap<String, Vec<Pid>>,
        settings: &BTreeMap<String, Setting>,
        routes: &BTreeMap<String, String>,
        now: Instant,
    ) -> BTreeMap<String, FailedStart> {
        let mut failed = failed
            .iter()
            .map(|(app, target)| {
                let error = TapError::ProcessesGone;
                let failure = record_failure(None, target.clone(), &error, now);
                (app.to_string(), failure)
            })
            .collect();
        let wanted = wanted_taps(
            apps,
            settings,
            routes,
            &BTreeMap::new(),
            Some("out"),
            &Duck::NONE,
        );
        keep_wanted(&mut failed, |app| {
            wanted.get(app).map(|wanted| &wanted.target)
        });
        failed
    }

    #[test]
    fn the_failure_of_an_app_that_left_is_dropped_and_wakes_nothing() {
        let now = Instant::now();
        let settings = map(&[("a", Setting::new(50, false))]);
        let failed = [("a", target(&[1], "out"))];
        for apps in [BTreeMap::new(), map(&[("a", Vec::<Pid>::new())])] {
            let left = kept(&failed, &apps, &settings, &BTreeMap::new(), now);
            assert!(left.is_empty(), "{apps:?}");
            assert_eq!(next_retry(left.values(), now + RETRY_FIRST * 10), None);
        }
    }

    #[test]
    fn a_failure_whose_change_was_put_back_to_100_percent_is_dropped() {
        let now = Instant::now();
        let apps = map(&[("a", pids_of(&[1]))]);
        let failed = [("a", target(&[1], "out"))];
        let put_back = map(&[("a", Setting::default())]);
        assert!(kept(&failed, &apps, &put_back, &BTreeMap::new(), now).is_empty());
        assert!(kept(&failed, &apps, &BTreeMap::new(), &BTreeMap::new(), now).is_empty());
    }

    #[test]
    fn a_route_that_failed_twice_drops_its_failure() {
        let now = Instant::now();
        let apps = map(&[("a", pids_of(&[1])), ("b", pids_of(&[2]))]);
        let failed = [("a", routed(&[1], "desk")), ("b", routed(&[2], "desk"))];
        let saved = map(&[("a", route("desk")), ("b", route("desk"))]);
        let devices = [device("out", "Out"), device("desk", "Desk")];
        let gave_up = map(&[("a", "desk".to_string()), ("b", "desk".to_string())]);
        let routes = active_routes(&saved, &devices, Some("out"), &gave_up);
        assert!(routes.is_empty());
        let settings = map(&[("b", Setting::new(50, false))]);
        let left = kept(&failed, &apps, &settings, &routes, now);
        assert!(left.is_empty(), "{left:?}");
        assert_eq!(
            plan(
                &apps,
                &settings,
                &routes,
                &BTreeMap::new(),
                &waiting_targets(&left, now),
                Some("out"),
                &Duck::NONE
            ),
            [Action::Create {
                app: "b".into(),
                target: target(&[2], "out"),
                gain: 0.25,
                duck_only: false
            }],
            "100 %: no tap; a volume plays on the default at once"
        );
    }

    #[test]
    fn a_wanted_failure_stays_and_is_retried_at_its_time() {
        let now = Instant::now();
        let apps = map(&[("a", pids_of(&[1])), ("b", pids_of(&[2]))]);
        let settings = map(&[("a", Setting::new(50, false))]);
        let routes = map(&[("b", "desk".to_string())]);
        let failed = [("a", target(&[1], "out")), ("b", routed(&[2], "desk"))];
        let left = kept(&failed, &apps, &settings, &routes, now);
        assert_eq!(left.keys().collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(next_retry(left.values(), now), Some(RETRY_FIRST));
        let plan_at = |at| {
            plan(
                &apps,
                &settings,
                &routes,
                &BTreeMap::new(),
                &waiting_targets(&left, at),
                Some("out"),
                &Duck::NONE,
            )
        };
        assert!(plan_at(now + RETRY_FIRST - Duration::from_millis(1)).is_empty());
        assert_eq!(
            plan_at(now + RETRY_FIRST).len(),
            2,
            "both due at their time"
        );
    }

    #[test]
    fn wanted_taps_need_pids_and_a_device_and_a_reason() {
        let apps = map(&[
            ("muted", pids_of(&[1])),
            ("plain", pids_of(&[2])),
            ("gone", Vec::<Pid>::new()),
            ("routed", pids_of(&[3])),
        ]);
        let settings = map(&[
            ("muted", Setting::new(100, true)),
            ("plain", Setting::default()),
            ("gone", Setting::new(50, false)),
        ]);
        let routes = map(&[("routed", "desk".to_string())]);
        let wanted = wanted_taps(
            &apps,
            &settings,
            &routes,
            &BTreeMap::new(),
            Some("out"),
            &Duck::NONE,
        );
        assert_eq!(
            wanted.keys().collect::<Vec<_>>(),
            ["muted", "routed"],
            "muted at 100 % needs a tap; 100 % unmuted and no pids do not"
        );
        let without_output = wanted_taps(
            &apps,
            &settings,
            &routes,
            &BTreeMap::new(),
            None,
            &Duck::NONE,
        );
        assert_eq!(
            without_output.into_iter().collect::<Vec<_>>(),
            [(
                "routed".to_string(),
                Wanted {
                    target: routed(&[3], "desk"),
                    gain: 1.0,
                    duck_only: false
                }
            )],
            "a route needs no default device"
        );
        assert!(
            wanted_taps(
                &BTreeMap::new(),
                &settings,
                &routes,
                &BTreeMap::new(),
                Some("out"),
                &Duck::NONE
            )
            .is_empty()
        );
    }

    const SPOTIFY: &str = "com.spotify.client";
    const SAFARI: &str = "com.apple.Safari";
    const MUSIC: &str = "com.apple.Music";
    const ZOOM: &str = "us.zoom.xos";
    const LOGIC: &str = "com.apple.logic10";
    const TOOLCRAB: &str = "org.toolcrab.Toolcrab";

    fn ducking(factor: f32, playing: &[&str]) -> Duck {
        Duck {
            factor,
            active: true,
            playing: playing.iter().map(|app| app.to_string()).collect(),
            elsewhere: BTreeSet::new(),
            calls: false,
        }
    }

    fn duck_plan(
        apps: &BTreeMap<String, Vec<Pid>>,
        settings: &BTreeMap<String, Setting>,
        routes: &BTreeMap<String, String>,
        taps: &BTreeMap<String, TapTarget>,
        duck: &Duck,
    ) -> Vec<Action> {
        plan(
            apps,
            settings,
            routes,
            taps,
            &BTreeMap::new(),
            Some("out"),
            duck,
        )
    }

    #[test]
    fn a_duck_taps_only_controllable_apps_that_play_or_are_tapped() {
        let apps = map(&[
            (SPOTIFY, pids_of(&[1])),
            (SAFARI, pids_of(&[2])),
            (MUSIC, pids_of(&[3])),
            (ZOOM, pids_of(&[4])),
            (LOGIC, pids_of(&[5])),
            (TOOLCRAB, pids_of(&[6])),
            ("exe:/usr/bin/mpv", pids_of(&[7])),
            ("desktop:us.zoom.Zoom", pids_of(&[8])),
            (r"exe:C:\Apps\Discord.exe", pids_of(&[9])),
            ("exe:/opt/REAPER/reaper", pids_of(&[10])),
            ("gone", Vec::<Pid>::new()),
        ]);
        let taps = map(&[(MUSIC, target(&[3], "out"))]);
        let duck = ducking(
            0.2,
            &[
                SPOTIFY,
                ZOOM,
                LOGIC,
                TOOLCRAB,
                "exe:/usr/bin/mpv",
                "desktop:us.zoom.Zoom",
                r"exe:C:\Apps\Discord.exe",
                "exe:/opt/REAPER/reaper",
                "gone",
            ],
        );
        let low = ducked_gain(&Setting::default(), 0.2);
        assert!((low - 0.04).abs() < 1e-6);
        let create = |app: &str, pid| Action::Create {
            app: app.into(),
            target: target(&[pid], "out"),
            gain: low,
            duck_only: true,
        };
        assert_eq!(
            duck_plan(&apps, &BTreeMap::new(), &BTreeMap::new(), &taps, &duck),
            [
                Action::Gain {
                    app: MUSIC.into(),
                    gain: low
                },
                create(SPOTIFY, 1),
                create("exe:/usr/bin/mpv", 7),
            ],
            "silent Safari, call and music production apps (also by their Linux and Windows ids), \
             Toolcrab and pid-less rows stay"
        );
        assert_eq!(
            plan(
                &apps,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &taps,
                &BTreeMap::new(),
                None,
                &duck
            ),
            [Action::Destroy { app: MUSIC.into() }],
            "no output device: no duck taps"
        );
        let failed = map(&[(SPOTIFY, target(&[1], "out"))]);
        let blocked = plan(
            &apps,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &failed,
            Some("out"),
            &duck,
        );
        assert_eq!(
            blocked,
            [create("exe:/usr/bin/mpv", 7)],
            "a failed duck tap waits"
        );
    }

    #[test]
    fn a_duck_lowers_user_taps_and_keeps_their_output() {
        let apps = map(&[
            (SPOTIFY, pids_of(&[1])),
            (SAFARI, pids_of(&[2])),
            (MUSIC, pids_of(&[3])),
            (ZOOM, pids_of(&[4])),
        ]);
        let settings = map(&[
            (SPOTIFY, Setting::new(150, false)),
            (MUSIC, Setting::new(40, true)),
            (ZOOM, Setting::new(50, false)),
        ]);
        let routes = map(&[(SAFARI, "desk".to_string())]);
        let taps = map(&[(SPOTIFY, target(&[1], "out"))]);
        let actions = duck_plan(&apps, &settings, &routes, &taps, &ducking(0.2, &[]));
        assert_eq!(
            actions,
            [
                Action::Gain {
                    app: SPOTIFY.into(),
                    gain: gain_of_percent(30.0)
                },
                Action::Create {
                    app: MUSIC.into(),
                    target: target(&[3], "out"),
                    gain: 0.0,
                    duck_only: false
                },
                Action::Create {
                    app: SAFARI.into(),
                    target: routed(&[2], "desk"),
                    gain: ducked_gain(&Setting::default(), 0.2),
                    duck_only: false
                },
                Action::Create {
                    app: ZOOM.into(),
                    target: target(&[4], "out"),
                    gain: Setting::new(50, false).gain(),
                    duck_only: false
                },
            ],
            "150 % × 0.2 = 30 %; muted stays 0; routed stays routed; a call app keeps its volume"
        );
        let wanted = wanted_taps(
            &apps,
            &settings,
            &routes,
            &taps,
            Some("out"),
            &ducking(0.0, &[SAFARI]),
        );
        assert_eq!(wanted[SPOTIFY].gain, 0.0, "fully lowered");
        assert_eq!(wanted[SAFARI].target, routed(&[2], "desk"));
    }

    #[test]
    fn a_duck_lowers_call_apps_only_while_they_are_allowed() {
        let discord = r"exe:C:\Apps\Discord.exe";
        let apps = map(&[
            (ZOOM, pids_of(&[4])),
            (LOGIC, pids_of(&[5])),
            (TOOLCRAB, pids_of(&[6])),
            ("desktop:us.zoom.Zoom", pids_of(&[8])),
            (discord, pids_of(&[9])),
            ("exe:/opt/REAPER/reaper", pids_of(&[10])),
        ]);
        let settings = map(&[(ZOOM, Setting::new(50, false))]);
        let playing = [ZOOM, LOGIC, TOOLCRAB, "desktop:us.zoom.Zoom", discord];
        let allowed = Duck {
            calls: true,
            ..ducking(0.2, &playing)
        };
        let low = ducked_gain(&Setting::default(), 0.2);
        let create = |app: &str, pid, gain, duck_only| Action::Create {
            app: app.into(),
            target: target(&[pid], "out"),
            gain,
            duck_only,
        };
        assert_eq!(
            duck_plan(
                &apps,
                &settings,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &allowed
            ),
            [
                create("desktop:us.zoom.Zoom", 8, low, true),
                create(discord, 9, low, true),
                create(ZOOM, 4, ducked_gain(&Setting::new(50, false), 0.2), false),
            ],
            "50 % × 0.2 = 10 %; music production apps and Toolcrab stay"
        );
        assert_eq!(
            duck_plan(
                &apps,
                &settings,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &ducking(0.2, &playing)
            ),
            [create(ZOOM, 4, Setting::new(50, false).gain(), false)],
            "not allowed: no duck taps, its own volume unlowered"
        );
        let taps = map(&[(discord, target(&[9], "out"))]);
        assert_eq!(
            duck_plan(&apps, &BTreeMap::new(), &BTreeMap::new(), &taps, &{
                Duck {
                    calls: false,
                    ..allowed.clone()
                }
            }),
            [Action::Destroy {
                app: discord.into()
            }],
            "turned off mid-duck: its duck tap goes"
        );
        let idle = Duck {
            calls: true,
            ..Duck::NONE
        };
        assert_eq!(
            duck_plan(&apps, &BTreeMap::new(), &BTreeMap::new(), &taps, &idle),
            [Action::Destroy {
                app: discord.into()
            }],
            "allowed but no duck: nothing lowered"
        );
    }

    #[test]
    fn a_duck_that_starts_taps_at_full_gain() {
        let apps = map(&[(SPOTIFY, pids_of(&[1]))]);
        let settings = map(&[(SPOTIFY, Setting::new(80, false))]);
        let wanted = wanted_taps(
            &apps,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            Some("out"),
            &ducking(1.0, &[SPOTIFY]),
        );
        assert_eq!(
            wanted[SPOTIFY],
            Wanted {
                target: target(&[1], "out"),
                gain: 1.0,
                duck_only: true
            }
        );
        let own = wanted_taps(
            &apps,
            &settings,
            &BTreeMap::new(),
            &BTreeMap::new(),
            Some("out"),
            &ducking(1.0, &[SPOTIFY]),
        );
        assert_eq!(own[SPOTIFY].gain, Setting::new(80, false).gain());
        assert!(!own[SPOTIFY].duck_only, "its own setting wants the tap");
    }

    #[test]
    fn an_inactive_duck_plans_as_without_one() {
        let apps = map(&[
            (SPOTIFY, pids_of(&[1])),
            (SAFARI, pids_of(&[2])),
            (MUSIC, pids_of(&[3])),
        ]);
        let settings = map(&[(SAFARI, Setting::new(150, false))]);
        let routes = map(&[(MUSIC, "desk".to_string())]);
        let taps = map(&[
            (SPOTIFY, target(&[1], "out")),
            (SAFARI, target(&[2], "out")),
        ]);
        let idle = Duck {
            factor: 1.0,
            active: false,
            playing: [SPOTIFY, SAFARI, MUSIC]
                .into_iter()
                .map(String::from)
                .collect(),
            elsewhere: BTreeSet::new(),
            calls: false,
        };
        let without = duck_plan(&apps, &settings, &routes, &taps, &Duck::NONE);
        assert_eq!(duck_plan(&apps, &settings, &routes, &taps, &idle), without);
        assert_eq!(
            without,
            [
                Action::Gain {
                    app: SAFARI.into(),
                    gain: 1.5
                },
                Action::Destroy {
                    app: SPOTIFY.into()
                },
                Action::Create {
                    app: MUSIC.into(),
                    target: routed(&[3], "desk"),
                    gain: 1.0,
                    duck_only: false
                },
            ],
            "a duck tap goes once the duck is over"
        );
    }

    const HOLD_MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_tap_lingers_while_its_app_plays_and_less_than_the_hold_after() {
        let t0 = Instant::now();
        assert!(lingers(None, t0), "playing");
        assert!(lingers(None, t0 + LINGER_HOLD * 100), "playing for long");
        assert!(lingers(Some(t0), t0), "just stopped");
        assert!(lingers(Some(t0), t0 + LINGER_HOLD - HOLD_MS), "just under");
        assert!(!lingers(Some(t0), t0 + LINGER_HOLD), "at the hold");
        assert!(!lingers(Some(t0), t0 + LINGER_HOLD + HOLD_MS), "over");
        assert_eq!(linger_end(None), None);
        assert_eq!(linger_end(Some(t0)), Some(t0 + LINGER_HOLD));
    }

    #[test]
    fn quiet_is_counted_from_the_first_snapshot_without_playing() {
        let t0 = Instant::now();
        let apps = map(&[("a", pids_of(&[1])), ("b", pids_of(&[2]))]);
        let playing = |names: &[&str]| -> BTreeSet<String> {
            names.iter().map(|name| name.to_string()).collect()
        };
        let mut quiet = BTreeMap::new();
        track_quiet(&mut quiet, &apps, &playing(&["a"]), t0);
        assert_eq!(quiet, map(&[("b", t0)]), "a plays");
        let t1 = t0 + Duration::from_millis(300);
        track_quiet(&mut quiet, &apps, &playing(&[]), t1);
        assert_eq!(
            quiet,
            map(&[("a", t1), ("b", t0)]),
            "b keeps its first quiet"
        );
        let t2 = t1 + Duration::from_millis(300);
        track_quiet(&mut quiet, &apps, &playing(&["a"]), t2);
        assert_eq!(quiet, map(&[("b", t0)]), "a plays again: its quiet is over");
        track_quiet(&mut quiet, &map(&[("a", pids_of(&[1]))]), &playing(&[]), t2);
        assert_eq!(quiet, map(&[("a", t2)]), "b went");
    }

    /// `plan` then `linger` with the app "a" (pid 1) on "out", tapped on `tap`.
    fn lingered(
        settings: &BTreeMap<String, Setting>,
        tap: TapTarget,
        output: Option<&str>,
        quiet: Option<Instant>,
        now: Instant,
    ) -> Vec<Action> {
        let apps = map(&[("a", pids_of(&[1]))]);
        let taps = map(&[("a", tap)]);
        let quiet_since: BTreeMap<String, Instant> =
            quiet.map(|at| ("a".into(), at)).into_iter().collect();
        let actions = plan(
            &apps,
            settings,
            &BTreeMap::new(),
            &taps,
            &BTreeMap::new(),
            output,
            &Duck::NONE,
        );
        linger(
            actions,
            &apps,
            &taps,
            output,
            &BTreeSet::new(),
            &quiet_since,
            now,
        )
    }

    #[test]
    fn a_tap_no_longer_needed_lingers_until_its_app_was_quiet_for_the_hold() {
        let t0 = Instant::now();
        let reset = map(&[("a", Setting::default())]);
        let tap = || target(&[1], "out");
        let stays = [Action::Linger { app: "a".into() }];
        let goes = [Action::Destroy { app: "a".into() }];
        assert_eq!(
            lingered(&reset, tap(), Some("out"), None, t0),
            stays,
            "back to default while playing"
        );
        assert_eq!(
            lingered(&BTreeMap::new(), tap(), Some("out"), None, t0),
            stays,
            "setting removed"
        );
        let quiet = Some(t0);
        let at = |after: Duration| lingered(&reset, tap(), Some("out"), quiet, t0 + after);
        assert_eq!(
            at(LINGER_HOLD - HOLD_MS),
            stays,
            "quiet just under the hold"
        );
        assert_eq!(at(LINGER_HOLD), goes, "quiet for the hold");
        assert_eq!(at(LINGER_HOLD * 5), goes, "quiet for longer");
        assert_eq!(
            lingered(&reset, tap(), Some("out"), None, t0 + LINGER_HOLD * 5),
            stays,
            "playing again inside the hold counts from the next quiet"
        );
    }

    #[test]
    fn a_lingering_tap_needed_again_is_reused() {
        let t0 = Instant::now();
        let lowered = map(&[("a", Setting::new(40, false))]);
        assert_eq!(
            lingered(&lowered, target(&[1], "out"), Some("out"), None, t0),
            [Action::Gain {
                app: "a".into(),
                gain: Setting::new(40, false).gain()
            }],
            "moved off 100 %: no new tap"
        );
        let apps = map(&[("a", pids_of(&[1]))]);
        let taps = map(&[("a", target(&[1], "out"))]);
        assert_eq!(
            duck_plan(
                &apps,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &taps,
                &ducking(0.5, &[])
            ),
            [Action::Gain {
                app: "a".into(),
                gain: ducked_gain(&Setting::default(), 0.5)
            }],
            "the next duck takes it over, even before the app shows as playing"
        );
    }

    #[test]
    fn a_tap_that_would_need_rebuilding_to_linger_goes() {
        let t0 = Instant::now();
        let reset = BTreeMap::new();
        let goes = [Action::Destroy { app: "a".into() }];
        assert_eq!(
            lingered(&reset, target(&[1], "out"), Some("headphones"), None, t0),
            goes,
            "the default output moved"
        );
        assert_eq!(
            lingered(&reset, target(&[1], "out"), None, None, t0),
            goes,
            "no output"
        );
        assert_eq!(
            lingered(&reset, target(&[1, 2], "out"), Some("out"), None, t0),
            goes,
            "a helper went"
        );
        assert_eq!(
            lingered(&reset, routed(&[1], "out"), Some("out"), None, t0),
            goes,
            "a route that ended"
        );
        let taps = map(&[("a", target(&[1], "out"))]);
        let quit = plan(
            &BTreeMap::new(),
            &reset,
            &BTreeMap::new(),
            &taps,
            &BTreeMap::new(),
            Some("out"),
            &Duck::NONE,
        );
        assert_eq!(
            linger(
                quit,
                &BTreeMap::new(),
                &taps,
                Some("out"),
                &BTreeSet::new(),
                &BTreeMap::new(),
                t0
            ),
            goes,
            "the app quit"
        );
    }

    #[test]
    fn a_duck_tap_lingers_after_the_duck_while_its_app_plays_then_goes() {
        let t0 = Instant::now();
        let apps = map(&[(SPOTIFY, pids_of(&[1])), (SAFARI, pids_of(&[2]))]);
        let taps = map(&[
            (SPOTIFY, target(&[1], "out")),
            (SAFARI, target(&[2], "out")),
        ]);
        let over = duck_plan(
            &apps,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &taps,
            &Duck::NONE,
        );
        let quiet = map(&[(SAFARI, t0)]);
        let none = BTreeSet::new();
        assert_eq!(
            linger(over.clone(), &apps, &taps, Some("out"), &none, &quiet, t0),
            [
                Action::Linger { app: SAFARI.into() },
                Action::Linger {
                    app: SPOTIFY.into()
                },
            ],
            "the duck is over: both stay"
        );
        let paused = map(&[(SAFARI, t0), (SPOTIFY, t0 + Duration::from_millis(500))]);
        let later = t0 + LINGER_HOLD;
        assert_eq!(
            linger(
                over.clone(),
                &apps,
                &taps,
                Some("out"),
                &none,
                &paused,
                later
            ),
            [
                Action::Destroy { app: SAFARI.into() },
                Action::Linger {
                    app: SPOTIFY.into()
                },
            ],
            "each goes a hold after its own pause"
        );
        let hdmi = [SPOTIFY.to_string()].into();
        assert_eq!(
            linger(over, &apps, &taps, Some("out"), &hdmi, &quiet, t0),
            [
                Action::Linger { app: SAFARI.into() },
                Action::Destroy {
                    app: SPOTIFY.into()
                },
            ],
            "an app that plays elsewhere itself goes back there at once"
        );
    }

    #[test]
    fn an_app_plays_elsewhere_when_one_of_its_devices_is_not_the_default() {
        let own = |uids: &[&str]| uids.iter().map(|uid| uid.to_string()).collect::<Vec<_>>();
        assert!(!plays_elsewhere(&own(&[]), Some("out")), "not known");
        assert!(!plays_elsewhere(&own(&["out"]), Some("out")));
        assert!(plays_elsewhere(&own(&["hdmi"]), Some("out")));
        assert!(plays_elsewhere(&own(&["out", "hdmi"]), Some("out")));
        assert!(plays_elsewhere(&own(&["out"]), None), "no default output");
        assert!(!plays_elsewhere(&own(&[]), None));
    }

    #[test]
    fn a_duck_leaves_an_app_that_plays_elsewhere_itself_untapped() {
        let apps = map(&[
            (SPOTIFY, pids_of(&[1])),
            (SAFARI, pids_of(&[2])),
            (MUSIC, pids_of(&[3])),
        ]);
        let settings = map(&[(MUSIC, Setting::new(50, false))]);
        let taps = map(&[(SAFARI, target(&[2], "out")), (MUSIC, target(&[3], "out"))]);
        let mut duck = ducking(0.5, &[SPOTIFY, SAFARI, MUSIC]);
        duck.elsewhere = [SPOTIFY, SAFARI, MUSIC].map(String::from).into();
        assert_eq!(
            duck_plan(&apps, &settings, &BTreeMap::new(), &taps, &duck),
            [
                Action::Gain {
                    app: MUSIC.into(),
                    gain: ducked_gain(&Setting::new(50, false), 0.5)
                },
                Action::Destroy { app: SAFARI.into() },
            ],
            "no duck tap, a running one goes; a tap of the user's own setting is lowered"
        );
    }

    #[test]
    fn needed_taps_are_never_turned_into_lingering_ones() {
        let t0 = Instant::now();
        let apps = map(&[("a", pids_of(&[1])), ("b", pids_of(&[2]))]);
        let taps = map(&[("a", target(&[1], "out"))]);
        let settings = map(&[
            ("a", Setting::new(50, false)),
            ("b", Setting::new(20, false)),
        ]);
        let actions = plan(
            &apps,
            &settings,
            &BTreeMap::new(),
            &taps,
            &BTreeMap::new(),
            Some("headphones"),
            &Duck::NONE,
        );
        assert_eq!(
            linger(
                actions.clone(),
                &apps,
                &taps,
                Some("headphones"),
                &BTreeSet::new(),
                &BTreeMap::new(),
                t0
            ),
            actions,
            "rebuilds and creates stay"
        );
    }

    #[test]
    fn a_setting_needs_the_copy_for_a_curve_or_a_volume_above_100_and_names_the_curve_first() {
        use crate::service::points::tests::points;
        let flat = |volume| Setting::new(volume, false);
        let rock = |volume| flat(volume).with_equalizer(EqPreset::Rock);
        let cases = [
            (flat(0), None),
            (flat(80), None),
            (flat(100), None),
            (flat(101), Some(Lost::Boost)),
            (flat(150), Some(Lost::Boost)),
            (rock(0), None),
            (rock(1), Some(Lost::Equalizer)),
            (rock(80), Some(Lost::Equalizer)),
            (rock(100), Some(Lost::Equalizer)),
            (rock(101), Some(Lost::Equalizer)),
            (rock(200), Some(Lost::Equalizer)),
            (Setting::new(150, true), None),
            (Setting::new(80, true).with_equalizer(EqPreset::Rock), None),
            (flat(80).with_balance(-50), None),
        ];
        for (setting, lost) in cases {
            assert_eq!(setting.needs_replay(), lost, "{setting:?}");
        }

        let own = |db| flat(80).with_equalizer_points(points(&[(500.0, db)]));
        assert_eq!(own(4.0).needs_replay(), Some(Lost::Equalizer));
        assert_eq!(own(0.0).needs_replay(), None, "a point at 0 dB is flat");
        let kept = own(4.0).with_equalizer(EqPreset::Flat);
        assert_eq!(kept.needs_replay(), None, "kept points do not play");

        let master = EqSetting::default().with_choice(EqPreset::Rock);
        let follower = flat(80);
        assert_eq!(
            follower.resolved(master).needs_replay(),
            Some(Lost::Equalizer)
        );
        assert_eq!(follower.resolved(EqSetting::default()).needs_replay(), None);
        let own_flat = follower.with_equalizer(EqPreset::Flat);
        assert_eq!(own_flat.resolved(master).needs_replay(), None);
    }

    #[test]
    fn the_english_reason_names_what_is_lost_and_why() {
        let text = |lost, why| ReplayProblem { lost, why }.to_string();
        let cases = [
            (BoostProblem::Helper, "helper process"),
            (BoostProblem::SeveralDevices, "several devices"),
            (
                BoostProblem::StartedToolcrab,
                "Toolcrab was started from it",
            ),
            (BoostProblem::CaptureFailed, "the system stopped"),
        ];
        for (why, words) in cases {
            assert_eq!(text(Lost::Boost, why), why.to_string());
            let equalizer = text(Lost::Equalizer, why);
            assert!(
                equalizer.starts_with("its equalizer cannot play: "),
                "{equalizer}"
            );
            assert!(equalizer.contains(words), "{equalizer}");
            assert!(!equalizer.contains('%'), "{equalizer}");
        }
    }

    fn saved_bands() -> SavedEq {
        SavedEq {
            id: 3,
            curve: SavedCurve::Bands([1, 2, 3, 4, 5, -6, -7, -8, -9, -10]),
        }
    }

    fn saved_points() -> SavedEq {
        SavedEq {
            id: 4,
            curve: SavedCurve::Points(crate::service::points::tests::points(&[
                (100.0, 3.0),
                (2500.0, -4.0),
            ])),
        }
    }

    #[test]
    fn a_saved_preset_plays_its_curve_and_the_own_ones_are_kept() {
        let points = crate::service::points::tests::points(&[(50.0, 9.0)]);
        let own = Setting::default()
            .with_equalizer_points(points)
            .with_equalizer_curve([2; BANDS]);
        let bands = own.with_equalizer(saved_bands());
        assert_eq!(bands.equalizer_bands(), saved_bands().curve.bands());
        assert_eq!(bands.playing_points(), EqPoints::default());
        let gains = [1.0, 2.0, 3.0, 4.0, 5.0, -6.0, -7.0, -8.0, -9.0, -10.0];
        assert_eq!(bands.equalizer_curve(), EqGains(gains).into());
        let drawn = own.with_equalizer(saved_points());
        assert_eq!(drawn.equalizer_bands(), [0; BANDS]);
        assert_eq!(drawn.playing_points(), saved_points().curve.points());
        assert_eq!(
            drawn.equalizer_curve(),
            saved_points().curve.points().curve()
        );
        for setting in [bands, drawn] {
            assert_eq!(setting.equalizer_custom, [2; BANDS]);
            assert_eq!(setting.equalizer_points, points);
            assert!(!setting.plays_default());
            assert_eq!(setting.equalizer.unwrap().id(), "saved");
            assert_eq!(setting.with_equalizer(EqChoice::Custom), own);
        }
    }

    #[test]
    fn an_edit_of_a_saved_preset_becomes_the_own_curve_of_that_kind() {
        let points = crate::service::points::tests::points(&[(50.0, 9.0)]);
        let own = Setting::default()
            .with_equalizer_points(points)
            .with_equalizer_curve([2; BANDS]);
        let flat = EqSetting::default();
        let bands = own.with_equalizer(saved_bands());
        let moved = bands.with_equalizer_band(9, 7, flat);
        assert_eq!(moved.equalizer, Some(EqChoice::Custom));
        assert_eq!(moved.equalizer_custom, [1, 2, 3, 4, 5, -6, -7, -8, -9, 7]);
        assert_eq!(moved.equalizer_points, points, "the own points stay");

        let drawn = own.with_equalizer(saved_points());
        let mut edited = drawn.playing_points();
        edited.0[1] = points.0[0];
        let edited = drawn.with_equalizer_points(edited);
        assert_eq!(edited.equalizer, Some(EqChoice::Points));
        assert_eq!(
            edited.equalizer_points,
            crate::service::points::tests::points(&[(100.0, 3.0), (50.0, 9.0)])
        );
        assert_eq!(edited.equalizer_custom, [2; BANDS]);

        let mut from_points = [2; BANDS];
        from_points[0] = -1;
        let master = |saved: SavedEq| flat.with_curve([8; BANDS]).with_choice(saved);
        for setting in [
            drawn.with_equalizer_band(0, -1, flat),
            own.following()
                .with_equalizer_band(0, -1, master(saved_points())),
        ] {
            assert_eq!(setting.equalizer, Some(EqChoice::Custom));
            assert_eq!(setting.equalizer_custom, from_points, "the kept sliders");
            assert_eq!(setting.equalizer_points, points);
        }
        let follower = own
            .following()
            .with_equalizer_band(0, -1, master(saved_bands()));
        assert_eq!(
            follower.equalizer_custom,
            [-1, 2, 3, 4, 5, -6, -7, -8, -9, -10],
            "a follower starts from the preset the master plays"
        );
        assert_eq!(master(saved_points()).with_band(1, 0).custom[..2], [8, 0]);
    }

    #[test]
    fn a_replaced_preset_changes_only_who_plays_it() {
        let changed = SavedEq {
            id: 3,
            ..saved_points()
        };
        let user = Setting::new(40, true)
            .with_equalizer_curve([2; BANDS])
            .with_equalizer(saved_bands());
        assert_eq!(
            user.with_replaced_preset(changed),
            user.with_equalizer(changed)
        );
        for other in [
            user.with_equalizer(saved_points()),
            user.with_equalizer(EqChoice::Custom),
            user.with_equalizer(EqPreset::Rock),
            user.following(),
        ] {
            assert_eq!(other.with_replaced_preset(changed), other);
        }
    }

    #[test]
    fn a_deleted_preset_leaves_its_sound_as_the_own_curve_of_that_kind() {
        let points = crate::service::points::tests::points(&[(50.0, 9.0)]);
        let own = Setting::new(40, true)
            .with_equalizer_points(points)
            .with_equalizer_curve([2; BANDS]);
        let bands = own.with_equalizer(saved_bands());
        let kept = bands.without_preset(3);
        assert_eq!(kept.equalizer, Some(EqChoice::Custom));
        assert_eq!(kept.equalizer_custom, saved_bands().curve.bands());
        assert_eq!(kept.equalizer_points, points);
        assert_eq!(kept.equalizer_curve(), bands.equalizer_curve());

        let drawn = own.with_equalizer(saved_points());
        let kept = drawn.without_preset(4);
        assert_eq!(kept.equalizer, Some(EqChoice::Points));
        assert_eq!(kept.equalizer_points, saved_points().curve.points());
        assert_eq!(kept.equalizer_custom, [2; BANDS]);
        assert_eq!(kept.equalizer_curve(), drawn.equalizer_curve());
        assert_eq!((kept.volume, kept.muted), (40, true));

        for other in [
            drawn,
            own,
            own.with_equalizer(EqChoice::Points),
            own.with_equalizer(EqPreset::Rock),
            own.following(),
        ] {
            assert_eq!(other.without_preset(3), other);
        }
    }
}
