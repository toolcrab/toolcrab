//! The per-app audio commands: their names and specs, the answers of `handle`, and the
//! argument parsing of the equalizer commands.

use anyhow::{Result, bail};
use serde_json::{Value, json};
use toolcrab_core::{Command, CommandSpec, Effect, LogArgs};
use toolcrab_platform::equalizer::{BANDS, EqBand, MAX_HZ, MIN_HZ};

use crate::service::points::{band_of_json, band_of_text, kind_ids};
use crate::service::{
    Apply, AudioApp, Change, EqChoice, EqPoint, EqPoints, EqSetting, EqualizerBlock, Level,
    MAX_BALANCE, MAX_VOLUME, Setting, Shared,
};

pub const LIST: &str = "audio.list";
pub const SET: &str = "audio.set";
pub const MUTE: &str = "audio.mute";
pub const RESET: &str = "audio.reset";
pub const MUTE_ALL: &str = "audio.mute_all";
pub const MIC_MUTE: &str = "audio.mic_mute";
pub const STATUS: &str = "audio.status";
pub const OUTPUTS: &str = "audio.outputs";
pub const SET_OUTPUT: &str = "audio.set_output";
pub const APP_OUTPUT: &str = "audio.app_output";
pub const BALANCE: &str = "audio.balance";
pub const DEVICE_BALANCE: &str = "audio.device_balance";
pub const EQUALIZER: &str = "audio.equalizer";
pub const MASTER_EQUALIZER: &str = "audio.master_equalizer";

/// The `audio.equalizer` preset id that has the app follow the master equalizer.
const FOLLOW_ID: &str = "default";

/// The specs of every audio command.
pub(crate) fn specs() -> Vec<CommandSpec> {
    let app = json!({ "type": "string", "description": "Bundle id or exact app name." });
    vec![
        CommandSpec {
            name: LIST.into(),
            description: "List apps that use audio, playing first. `playing` = an output stream is open (it may \
                          be silent: browsers keep one open); `audible` = sound was measured in the last 1.5 s, \
                          known for apps whose volume is changed, and for every app with an open stream \
                          while the mixer is open in the popover (null otherwise). \
                          `equalizer_points` = the points the app plays, `equalizer_points_left_out` = \
                          those its output cannot play, as their `hz` is too high for its sample rate. \
                          `equalizer` = the app's own choice, `default` = it follows the master equalizer; \
                          `equalizer_bands` and `equalizer_points` are then the master's, or flat while the \
                          master does not reach the app. `master_left_out` = it follows the master, but does \
                          not play on the default output device, or there is no output device, so its sound \
                          is left as it is. `reason` = \
                          why the app cannot be controlled, or why a part of its setting is not heard."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "playing": { "type": "boolean", "description": "Only apps with an open output stream." },
                    "all": { "type": "boolean", "description": "Also system processes that are not apps." },
                },
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        CommandSpec {
            name: SET.into(),
            description: "Set an app's volume in percent. 100 = its own volume, 0 = silent, up to 200 = twice as \
                          loud where the system allows it (Windows: only with audio.boost_above_100 on). 0 also \
                          mutes the app; a volume above 0 unmutes it."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "app": app,
                    "volume": { "type": "integer", "minimum": 0, "maximum": MAX_VOLUME, "description": "Percent." },
                },
                "required": ["app", "volume"],
                "x-positional": ["app", "volume"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec {
            name: BALANCE.into(),
            description: "Set an app's left/right balance. -100 = full left, 0 = centre, 100 = full right. The \
                          other side fades out; nothing gets louder. Within 4 of the centre is the centre."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "app": app,
                    "balance": { "type": "integer", "minimum": -MAX_BALANCE, "maximum": MAX_BALANCE, "description": "-100 (left) to 100 (right)." },
                },
                "required": ["app", "balance"],
                "x-positional": ["app", "balance"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec {
            name: EQUALIZER.into(),
            description: "Set an app's own equalizer preset, curve or points. It replaces the \
                          master equalizer for that app; `default` has the app follow the master \
                          again (as every app does at first), `flat` turns it off for that app, \
                          `custom` plays the app's own curve, set with `bands`, and `points` its own \
                          points, set with `points`."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "app": app,
                    "preset": { "type": "string", "enum": app_preset_ids(), "description": "A preset's id, `custom` for the app's own curve and `points` for its own points (as last set when `bands` or `points` is left out), or `default` to follow the master equalizer." },
                    "bands": bands_param("The app's own curve"),
                    "points": points_param("The app's own points"),
                },
                "required": ["app"],
                "x-positional": ["app", "preset"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All)
        .needs(Some(toolcrab_platform::Capability::AppEqualizer)),
        CommandSpec {
            name: MASTER_EQUALIZER.into(),
            description: "Set the master equalizer, which every app without its own plays. \
                          An app's own choice (audio.equalizer) replaces it. `flat` turns it off; \
                          `custom` plays the master's own curve, set with `bands`, and `points` its own \
                          points, set with `points`. Refused while the setting audio.master_equalizer_on is \
                          off. audio.status shows it."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "enum": EqChoice::ids(), "description": "A preset's id, `custom` for the master's own curve or `points` for its own points (as last set when `bands` or `points` is left out)." },
                    "bands": bands_param("The master's own curve"),
                    "points": points_param("The master's own points"),
                },
                "x-positional": ["preset"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All)
        .needs(Some(toolcrab_platform::Capability::AppEqualizer)),
        CommandSpec {
            name: MUTE.into(),
            description: "Mute or unmute one app's sound. Muting keeps its volume; unmuting at 0 brings back the \
                          volume it had before 0, else 100. Use this to silence music."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "app": app,
                    "muted": { "type": "boolean", "description": "False to unmute; default true." },
                },
                "required": ["app"],
                "x-positional": ["app"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec {
            name: MUTE_ALL.into(),
            description: "Mute or unmute all sound, like the keyboard's mute key. It is the system output mute of \
                          the current output device. Without `muted` it toggles. Fails when the device has \
                          no mute control. Unmuting at 0 % brings back the volume Toolcrab took to 0."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "muted": { "type": "boolean", "description": "True to mute, false to unmute; omit to toggle." },
                },
            }),
            effect: Effect::Changes,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec {
            name: MIC_MUTE.into(),
            description: "Mute or unmute the microphone. It uses the mute control of the current input device. Without \
                          `muted` it toggles. Fails when the device has no mute control. Records nothing. \
                          Unmuting at 0 % brings back the volume Toolcrab took to 0."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "muted": { "type": "boolean", "description": "True (on) to mute, false (off) to unmute; omit to toggle." },
                },
                "x-positional": ["muted"],
            }),
            effect: Effect::Changes,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec {
            name: DEVICE_BALANCE.into(),
            description: "Set the output device's left/right balance. It is the balance of the current output \
                          device that the Sound settings set: -100 = full left, 0 = centre, 100 = full right. Within 4 of the centre is the \
                          centre. Fails when the device has none (mono, many HDMI and Bluetooth devices)."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "balance": { "type": "integer", "minimum": -MAX_BALANCE, "maximum": MAX_BALANCE, "description": "-100 (left) to 100 (right)." },
                },
                "required": ["balance"],
                "x-positional": ["balance"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec {
            name: STATUS.into(),
            description: "Show the output mute, microphone mute, output balance and master equalizer. `output_muted` = the output device is muted, `input_muted` = \
                          the microphone is muted (null when the device has no mute control), \
                          `output_balance` = the output device's balance, -100 to 100, as last read (null \
                          when it has none), `master_equalizer`, `master_equalizer_bands` and \
                          `master_equalizer_points` = the master equalizer as saved, with that choice's curve and points, \
                          `master_equalizer_on` = the master plays; while false, apps without their own \
                          equalizer play flat (all four null where the per-app equalizer is not available)."
                .into(),
            params: json!({ "type": "object", "properties": {} }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        CommandSpec::without_params(
            OUTPUTS,
            "List the audio output devices and which one is the default. Each has `id` (stable), \
             `name` and `transport`.",
            Effect::ReadOnly,
        ),
        CommandSpec {
            name: SET_OUTPUT.into(),
            description: "Switch the system's default audio output device. Name it by id, or by a name that only \
                          one device has."
                .into(),
            params: json!({
                "type": "object",
                "properties": { "device": { "type": "string", "description": "Device id or unique name (see audio.outputs)." } },
                "required": ["device"],
                "x-positional": ["device"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All)
        .needs(Some(toolcrab_platform::Capability::OutputChoice)),
        CommandSpec {
            name: APP_OUTPUT.into(),
            description: "Play one app on a chosen output device. Use `default` for the system default. \
                          Remembered per app; while that device is not connected the app plays on the default."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name or bundle id." },
                    "device": { "type": "string", "description": "Device id, unique name, or `default`." },
                },
                "required": ["app", "device"],
                "x-positional": ["app", "device"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All)
        .needs(Some(toolcrab_platform::Capability::AppOutput)),
        CommandSpec {
            name: RESET.into(),
            description: "Reset volume, mute, balance and equalizer of one app, or of all without `app`. \
                          Each goes back to 100 %, unmuted, centred and following the master equalizer; \
                          without `app` the master equalizer goes back to flat too."
                .into(),
            params: json!({
                "type": "object",
                "properties": { "app": app },
                "x-positional": ["app"],
            }),
            effect: Effect::Destructive,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
    ]
}

/// Runs `command`; `running` tells whether the audio service runs.
pub(crate) fn handle(shared: &Shared, running: bool, command: Command) -> Result<Value> {
    let app = command.args["app"].as_str().unwrap_or_default();
    let fail = |message: String| anyhow::anyhow!(message);
    match command.name.as_str() {
        LIST => {
            let only_playing = command.args["playing"].as_bool().unwrap_or(false);
            let all = command.args["all"].as_bool().unwrap_or(false);
            Ok(list(shared, only_playing, all))
        }
        SET => {
            let volume = command.args["volume"].as_i64().unwrap_or(100);
            let max = shared.max_volume();
            if volume > i64::from(max) {
                let switch = shared.offers(toolcrab_platform::Capability::DelayedBoost);
                bail!(
                    "`volume` must be at most {max} here{}",
                    boost_hint(max, switch)
                );
            }
            let change = volume_change(volume, None, max);
            let changed = shared
                .update(
                    app,
                    |setting| *setting = setting.changed(change),
                    Apply::Wait,
                )
                .map_err(fail)?;
            Ok(row_json(shared, &changed, None))
        }
        BALANCE => {
            let balance = command.args["balance"].as_i64().unwrap_or(0);
            let changed = shared
                .update(
                    app,
                    |setting| *setting = setting.with_balance(balance),
                    Apply::Wait,
                )
                .map_err(fail)?;
            Ok(row_json(shared, &changed, None))
        }
        EQUALIZER => {
            let change = equalizer_change(shared, &command.args, true).map_err(fail)?;
            let changed = shared
                .update(
                    app,
                    |setting| *setting = change.of_app(*setting),
                    Apply::Wait,
                )
                .map_err(fail)?;
            Ok(row_json(shared, &changed, None))
        }
        MASTER_EQUALIZER => {
            require_master(shared).map_err(fail)?;
            let change = equalizer_change(shared, &command.args, false).map_err(fail)?;
            let master = shared
                .set_master_equalizer(|master| change.of_master(master), Apply::Wait)
                .map_err(fail)?;
            Ok(master_json(Some(master)))
        }
        MUTE => {
            let change = Change::Mute(command.args["muted"].as_bool().unwrap_or(true));
            let changed = shared
                .update(
                    app,
                    |setting| *setting = setting.changed(change),
                    Apply::Wait,
                )
                .map_err(fail)?;
            Ok(row_json(shared, &changed, None))
        }
        MUTE_ALL => {
            let muted = command.args["muted"].as_bool();
            let muted = shared.mute_all(muted, Apply::Wait).map_err(fail)?;
            Ok(json!({ "output_muted": muted }))
        }
        STATUS => {
            if !running {
                bail!("per-app audio is not running");
            }
            let master = require_equalizer(shared)
                .ok()
                .map(|()| shared.master_equalizer());
            let mut status = master_json(master);
            status["master_equalizer_on"] = json!(master.map(|_| shared.master_on()));
            status["output_muted"] = json!(shared.output_muted());
            status["input_muted"] = json!(shared.input_muted());
            status["output_balance"] = json!(shared.output_balance());
            Ok(status)
        }
        DEVICE_BALANCE => {
            let balance = command.args["balance"].as_i64().unwrap_or(0);
            let balance = i32::try_from(balance).unwrap_or_default();
            let set = shared.set_output_balance(balance).map_err(fail)?;
            Ok(json!({ "output_balance": set }))
        }
        MIC_MUTE => {
            let muted = command.args["muted"].as_bool();
            let muted = shared.mic_mute(muted, Apply::Wait).map_err(fail)?;
            Ok(json!({ "input_muted": muted }))
        }
        OUTPUTS => {
            if !running {
                bail!("per-app audio is not running");
            }
            Ok(outputs(shared))
        }
        SET_OUTPUT => {
            let wanted = command.args["device"].as_str().unwrap_or_default();
            let device = shared
                .set_default_output(wanted, Apply::Wait)
                .map_err(fail)?;
            Ok(json!({ "default": device.uid, "name": device.name }))
        }
        APP_OUTPUT => {
            let wanted = command.args["device"].as_str().unwrap_or_default();
            let device = (!wanted.trim().eq_ignore_ascii_case("default")).then_some(wanted);
            let (bundle, route) = shared
                .set_app_output(app, device, Apply::Wait)
                .map_err(fail)?;
            Ok(json!({
                "app": bundle,
                "device": route.as_ref().map(|route| route.uid.clone()),
                "name": route.map_or("System default".to_string(), |route| route.name),
            }))
        }
        RESET => {
            let target = command.args["app"].as_str();
            let reset = shared.reset(target, Apply::Wait).map_err(fail)?;
            Ok(json!({ "reset": reset }))
        }
        other => bail!("unknown command `{other}`"),
    }
}

/// Why `audio.set` cannot go above `max` here: the switch to turn on, when there is one.
fn boost_hint(max: u16, switch: bool) -> &'static str {
    if max < MAX_VOLUME && switch {
        "; turn on audio.boost_above_100 (Allow volume above 100 %) for up to 200"
    } else {
        ""
    }
}

/// Setting an app to `volume`, clamped to 0..=`max`.
pub(crate) fn volume_change(volume: i64, start: Option<Level>, max: u16) -> Change {
    Change::Volume {
        volume: volume.clamp(0, i64::from(max)) as u16,
        start,
    }
}

/// A short name of a transport, for the commands.
pub fn transport_name(transport: toolcrab_platform::Transport) -> &'static str {
    use toolcrab_platform::Transport::*;
    match transport {
        BuiltInSpeakers => "built-in",
        Headphones => "headphones",
        Bluetooth => "bluetooth",
        Usb => "usb",
        Display => "display",
        AirPlay => "airplay",
        Virtual => "virtual",
        Aggregate => "aggregate",
        Other => "other",
    }
}

fn outputs(shared: &Shared) -> Value {
    let default = shared.default_output();
    Value::Array(
        shared
            .outputs()
            .iter()
            .map(|device| {
                json!({
                    "id": device.uid,
                    "name": device.name,
                    "transport": transport_name(device.transport),
                    "default": default.as_deref() == Some(device.uid.as_str()),
                })
            })
            .collect(),
    )
}

fn list(shared: &Shared, only_playing: bool, all: bool) -> Value {
    Value::Array(
        shared
            .apps()
            .iter()
            .filter(|app| all || app.has_owner)
            .filter(|app| app.playing || !only_playing)
            .map(|app| {
                let levels = app.key().and_then(|id| shared.take_levels(&id));
                row_json(shared, app, levels)
            })
            .collect(),
    )
}

/// The largest boost or cut of one band in whole dB.
const MAX_DB: i64 = toolcrab_platform::equalizer::MAX_BAND_DB as i64;

/// Refused where this system offers no app equalizer.
pub(crate) fn require_equalizer(shared: &Shared) -> Result<(), String> {
    if shared.offers(toolcrab_platform::Capability::AppEqualizer) {
        Ok(())
    } else {
        Err(toolcrab_platform::Unsupported("an equalizer for one app").to_string())
    }
}

/// Refused where this system offers no app equalizer or the user has the master turned off.
pub(crate) fn require_master(shared: &Shared) -> Result<(), String> {
    require_equalizer(shared)?;
    if shared.master_on() {
        Ok(())
    } else {
        Err(
            "the master equalizer is off; turn on audio.master_equalizer_on (Master equalizer) \
             to use it"
                .into(),
        )
    }
}

/// The choice named `id`, where this system offers an app equalizer.
fn equalizer_choice(shared: &Shared, id: &str) -> Result<EqChoice, String> {
    require_equalizer(shared)?;
    EqChoice::from_id(id).ok_or_else(|| {
        format!(
            "unknown equalizer preset {id:?}; use one of: {}",
            EqChoice::ids().join(", ")
        )
    })
}

/// Every preset id `audio.equalizer` takes: `EqChoice::ids` and `FOLLOW_ID`.
fn app_preset_ids() -> Vec<&'static str> {
    EqChoice::ids().into_iter().chain([FOLLOW_ID]).collect()
}

/// The `bands` parameter of the equalizer commands; `whose` names the curve.
fn bands_param(whose: &str) -> Value {
    json!({
        "anyOf": [
            { "type": "array", "items": { "type": "integer", "minimum": -MAX_DB, "maximum": MAX_DB }, "minItems": BANDS, "maxItems": BANDS },
            { "type": "string" },
        ],
        "description": format!("{whose}: 10 whole dB values, -12 to 12, lowest band (31 Hz) first; \
                                an array, or the numbers joined with commas. Only with `preset` `custom`, or alone."),
    })
}

/// The `points` parameter of the equalizer commands; `whose` names the points.
fn points_param(whose: &str) -> Value {
    json!({
        "anyOf": [
            {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "hz": { "type": "number", "minimum": MIN_HZ, "maximum": MAX_HZ },
                        "db": { "type": "number", "minimum": -MAX_DB, "maximum": MAX_DB },
                        "q": { "type": "number" },
                        "kind": { "type": "string", "enum": kind_ids() },
                    },
                    "required": ["hz", "db"],
                    "additionalProperties": false,
                },
                "maxItems": BANDS,
            },
            { "type": "string" },
        ],
        "description": format!("{whose}: up to 10, each with `hz` (20 to 20000, whole Hz), `db` (-12 to 12, \
                                steps of 0.5), `q` (the width, higher is narrower: 0.3 to 6, a shelf at most \
                                0.71; 1 when left out, 0.71 for a shelf) and `kind` (`peak` when left out). An \
                                array, or text such as 100:3,2500:-4:2,60:5:0.7:low_shelf (hz:db[:q[:kind]]). \
                                An empty list alone removes them all and leaves the chosen preset as it is; with \
                                `preset` `points` it also plays them, which is flat. Only with `preset` `points`, or alone."),
    })
}

/// Refused unless `band` is below `BANDS`.
pub(crate) fn check_band(band: usize) -> Result<(), String> {
    if band < BANDS {
        Ok(())
    } else {
        Err(format!("no equalizer band {band}; use 0 to {}", BANDS - 1))
    }
}

/// Exactly `BANDS` values as a curve.
pub(crate) fn curve_of(bands: &[i64]) -> Result<[i64; BANDS], String> {
    bands.try_into().map_err(|_| {
        format!(
            "the equalizer takes exactly {BANDS} bands, got {}",
            bands.len()
        )
    })
}

/// The keys of one point in `points`.
const POINT_KEYS: [&str; 4] = ["hz", "db", "q", "kind"];

/// What an equalizer command asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum EqCommand {
    /// The app follows the master again (`FOLLOW_ID`).
    Follow,
    Choice(EqChoice),
    Curve([i64; BANDS]),
    Points(EqPoints),
    /// The points are removed; what is chosen stays.
    ClearPoints,
}

impl EqCommand {
    fn of_app(self, setting: Setting) -> Setting {
        match self {
            Self::Follow => setting.following(),
            Self::Choice(choice) => setting.with_equalizer(choice),
            Self::Curve(curve) => setting.with_equalizer_curve(curve),
            Self::Points(points) => setting.with_equalizer_points(points),
            Self::ClearPoints => setting.without_equalizer_points(),
        }
    }

    /// Never `Follow`: `equalizer_change` refuses it for the master.
    fn of_master(self, master: EqSetting) -> EqSetting {
        match self {
            Self::Follow => {
                debug_assert!(false, "the master follows nothing");
                master
            }
            Self::Choice(choice) => master.with_choice(choice),
            Self::Curve(curve) => master.with_curve(curve),
            Self::Points(points) => master.with_points(points),
            Self::ClearPoints => master.without_points(),
        }
    }
}

/// What `audio.equalizer` (`follow` allowed) or `audio.master_equalizer` with `args` asks
/// for: `preset`, `bands` (alone or with `custom`) or `points` (alone or with `points`; none of
/// them alone only removes the kept ones); a value outside its range is refused.
pub(crate) fn equalizer_change(
    shared: &Shared,
    args: &Value,
    follow: bool,
) -> Result<EqCommand, String> {
    require_equalizer(shared)?;
    let preset = args["preset"].as_str();
    let given = |key: &str| args.get(key).filter(|value| !value.is_null());
    let bands = given("bands").map(band_values).transpose()?;
    let points = given("points").map(point_values).transpose()?;
    let (values, alone, wrong) = match (bands, points) {
        (Some(_), Some(_)) => return Err("give `bands` or `points`, not both".to_string()),
        (Some(curve), None) => (
            EqCommand::Curve(curve),
            EqChoice::Custom,
            "`bands` goes only with `preset` `custom` (or alone)",
        ),
        (None, Some(points)) => (
            EqCommand::Points(points),
            EqChoice::Points,
            "`points` goes only with `preset` `points` (or alone)",
        ),
        (None, None) => {
            return match preset {
                None => Err("give `preset`, `bands` or `points`".to_string()),
                Some(FOLLOW_ID) if follow => Ok(EqCommand::Follow),
                Some(id) => equalizer_choice(shared, id).map(EqCommand::Choice),
            };
        }
    };
    match preset {
        None if values == EqCommand::Points(EqPoints::default()) => Ok(EqCommand::ClearPoints),
        None => Ok(values),
        Some(FOLLOW_ID) if follow => Err(wrong.to_string()),
        Some(id) if equalizer_choice(shared, id)? == alone => Ok(values),
        Some(_) => Err(wrong.to_string()),
    }
}

/// `bands` of `audio.equalizer`: an array of integers or the numbers joined with commas,
/// `BANDS` of them, each -12 to 12.
fn band_values(bands: &Value) -> Result<[i64; BANDS], String> {
    let wrong = || format!("`bands` must be {BANDS} whole numbers from -{MAX_DB} to {MAX_DB}");
    let values: Vec<i64> = match bands {
        Value::Array(items) => items.iter().map(Value::as_i64).collect::<Option<_>>(),
        Value::String(text) => text
            .split(',')
            .map(|word| word.trim().parse().ok())
            .collect::<Option<_>>(),
        _ => None,
    }
    .ok_or_else(wrong)?;
    if values.iter().any(|db| !(-MAX_DB..=MAX_DB).contains(db)) {
        return Err(wrong());
    }
    curve_of(&values).map_err(|_| wrong())
}

/// `points` of `audio.equalizer`: an array of `{hz, db, q, kind}` or `hz:db[:q[:kind]]` joined
/// with commas, at most `BANDS` of them (none removes the points), each value in its range.
fn point_values(points: &Value) -> Result<EqPoints, String> {
    let bands: Vec<Result<EqBand, String>> = match points {
        Value::Array(items) => items.iter().map(strict_band_of_json).collect(),
        Value::String(text) if text.trim().is_empty() => Vec::new(),
        Value::String(text) => text.split(',').map(band_of_text).collect(),
        _ => {
            return Err("`points` must be a list, or `hz:db[:q[:kind]]` joined with commas".into());
        }
    };
    let points = bands
        .into_iter()
        .enumerate()
        .map(|(index, band)| {
            band.and_then(EqPoint::checked)
                .map_err(|error| format!("point {}: {error}", index + 1))
        })
        .collect::<Result<Vec<_>, _>>()?;
    EqPoints::of(&points).ok_or_else(|| {
        format!(
            "`points` takes at most {BANDS} points, got {}",
            points.len()
        )
    })
}

/// `band_of_json`, refusing a key it would ignore.
fn strict_band_of_json(value: &Value) -> Result<EqBand, String> {
    let keys = value.as_object().into_iter().flat_map(|point| point.keys());
    match keys
        .into_iter()
        .find(|key| !POINT_KEYS.contains(&key.as_str()))
    {
        Some(key) => Err(format!(
            "unknown key `{key}`; use {}",
            POINT_KEYS.join(", ")
        )),
        None => band_of_json(value),
    }
}

/// The master equalizer in command results (`None`: no app equalizer here).
fn master_json(master: Option<EqSetting>) -> Value {
    json!({
        "master_equalizer": master.map(|master| master.choice.id()),
        "master_equalizer_bands": master.map(|master| master.bands()),
        "master_equalizer_points": master.map(|master| master.playing_points().to_json()),
    })
}

/// `app_json` at the rate the app's equalizer runs at now.
fn row_json(
    shared: &Shared,
    app: &AudioApp,
    levels: Option<toolcrab_platform::TapLevels>,
) -> Value {
    let rate = app.key().and_then(|id| shared.equalizer_rate(&id));
    app_json(app, levels, rate)
}

/// One app in command results. `level` (input and output peak since the last read, 0–1) is
/// only present for apps with a tap; it shows the gain at work. `rate`: the sample rate its
/// equalizer runs at, if known; points it cannot play there are listed as left out. An app the
/// master does not reach has no curve: the master's is not its own.
pub(crate) fn app_json(
    app: &AudioApp,
    levels: Option<toolcrab_platform::TapLevels>,
    rate: Option<f32>,
) -> Value {
    let (bands, points) = if app.follows_in_vain() {
        Default::default()
    } else {
        (app.equalizer_bands, app.equalizer_points)
    };
    let (points, left_out) = points.split_at_rate(rate);
    let mut value = json!({
        "name": app.name,
        "bundle_id": app.key(),
        "pid": app.pid,
        "playing": app.playing,
        "audible": app.audible,
        "volume": app.volume,
        "muted": app.muted,
        "balance": app.balance,
        "equalizer": app.equalizer_own.map_or(FOLLOW_ID, EqChoice::id),
        "equalizer_bands": bands,
        "equalizer_points": points.to_json(),
        "equalizer_points_left_out": left_out.to_json(),
        "master_left_out": app.equalizer_block() == Some(EqualizerBlock::LeftOut),
        "controllable": app.controllable,
        "reason": app.reason,
    });
    if let Some(levels) = levels {
        value["level"] = json!({ "input": levels.input_peak, "output": levels.output_peak });
    }
    value
}
