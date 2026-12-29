//! The per-app audio commands: their names and specs, the answers of [`handle`], and the
//! argument parsing of the equalizer and preset commands.

use anyhow::{Result, bail};
use serde_json::{Value, json};
use toolcrab_core::{Command, CommandSpec, Effect, LogArgs, Logged};
use toolcrab_platform::AudioSide;
use toolcrab_platform::equalizer::{BANDS, EqBand, MAX_HZ, MIN_HZ};
use toolcrab_ui::i18n;

use crate::service::points::{band_of_json, band_of_text, kind_ids};
use crate::service::{
    Apply, AudioApp, Change, EqChoice, EqPoint, EqPoints, EqSetting, EqualizerBlock, Level,
    MAX_BALANCE, MAX_NAME_CHARS, MAX_PRESETS, MAX_VOLUME, PRESET_GONE, Preset, PresetChangeError,
    PresetError, PresetSource, Refused, SavedCurve, Setting, Shared, band_db,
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
pub const PRESETS: &str = "audio.presets";
pub const PRESET_SAVE: &str = "audio.preset_save";
pub const PRESET_RENAME: &str = "audio.preset_rename";
pub const PRESET_DELETE: &str = "audio.preset_delete";

/// The `audio.equalizer` preset id that has the app follow the master equalizer.
const FOLLOW_ID: &str = "default";

/// Where `bands` may stand in the equalizer commands.
const BANDS_WITH: &str = "Only with `preset` `custom`, or alone.";
/// What an empty list of `points` does in the equalizer commands, and where they may stand.
const POINTS_WITH: &str = "An empty list alone removes them all and leaves the chosen preset as it is; with \
                           `preset` `points` it also plays them, which is flat. Only with `preset` `points`, or alone.";
/// Where a curve may stand in `audio.preset_save`.
const ONE_SOURCE: &str = "Not with another source.";
/// What an empty list of `points` does in `audio.preset_save`, and where they may stand.
const POINTS_SOURCE: &str = "An empty list saves a flat preset. Not with another source.";
/// What the answers of the preset commands say when the change did not reach the file.
const NOT_WRITTEN: &str =
    "`written` false = the change could not be saved to disk, so a restart may undo it.";

pub(crate) fn specs() -> Vec<CommandSpec> {
    let app = json!({ "type": "string", "description": "Bundle id or exact app name." });
    let saved = json!({ "type": "string", "description": "The name of one of the user's own presets (audio.presets), in any case. Only alone, without `preset`, `bands` and `points`." });
    let preset = json!({ "type": "string", "description": "The preset's name (audio.presets), in any case." });
    let name = json!({ "type": "string", "description": format!("1 to {MAX_NAME_CHARS} characters, not the name of a built-in preset.") });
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
                          master does not reach the app. `saved` = it chose one of the user's own presets, \
                          whose name is `equalizer_saved` (else null). `master_left_out` = it follows the master, but does \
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
                          points, set with `points`. `saved` plays one of the user's own presets \
                          (audio.presets)."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "app": app,
                    "preset": { "type": "string", "enum": app_preset_ids(), "description": "A preset's id, `custom` for the app's own curve and `points` for its own points (as last set when `bands` or `points` is left out), or `default` to follow the master equalizer." },
                    "saved": saved,
                    "bands": bands_param("The app's own curve", BANDS_WITH),
                    "points": points_param("The app's own points", POINTS_WITH),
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
                          points, set with `points`. `saved` plays one of the user's own presets \
                          (audio.presets). Refused while the setting audio.master_equalizer_on is \
                          off. audio.status shows it."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "enum": EqChoice::ids(), "description": "A preset's id, `custom` for the master's own curve or `points` for its own points (as last set when `bands` or `points` is left out)." },
                    "saved": saved,
                    "bands": bands_param("The master's own curve", BANDS_WITH),
                    "points": points_param("The master's own points", POINTS_WITH),
                },
                "x-positional": ["preset"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All)
        .needs(Some(toolcrab_platform::Capability::AppEqualizer)),
        CommandSpec::without_params(
            PRESETS,
            "List the user's own equalizer presets and who uses them. Each has its `name` and either \
             `bands` (10 whole dB values, lowest band first) or `points`; `used_by` = the ids of the \
             apps that chose it, running or not; `master` = the master equalizer chose it. Built-in \
             presets are not listed.",
            Effect::ReadOnly,
        )
        .needs(Some(toolcrab_platform::Capability::AppEqualizer)),
        CommandSpec {
            name: PRESET_SAVE.into(),
            description: format!(
                "Save an equalizer curve as one of the user's own presets. Give exactly one \
                 source: `app` (the curve its row shows in the mixer), `master` (what the master equalizer plays), \
                 `bands` or `points`. An app or the master then plays the preset; it must not be \
                 flat. A name that is taken is refused without `replace`; a replaced preset \
                 changes at once in every app that uses it. At most {MAX_PRESETS} presets. An \
                 answer means that the preset is stored. `not_playing` in it = the app or the \
                 master does not play it: `why`, and `in_use` true if it still chose the preset \
                 and plays it once it can. {NOT_WRITTEN}"
            ),
            params: json!({
                "type": "object",
                "properties": {
                    "name": name,
                    "app": { "type": "string", "description": "Bundle id or exact app name. Saves the curve the app's row shows in the mixer; for an app the master leaves out (`master_left_out` in audio.list) that is the master's curve, as a starting point. The app plays the preset afterwards." },
                    "master": { "type": "boolean", "description": "True to save what the master equalizer plays; refused while the setting audio.master_equalizer_on is off." },
                    "bands": bands_param("The curve to save", ONE_SOURCE),
                    "points": points_param("The points to save", POINTS_SOURCE),
                    "replace": { "type": "boolean", "description": "True to overwrite the user's preset of that name, if there is one; default false." },
                },
                "required": ["name"],
                "x-positional": ["name"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All)
        .needs(Some(toolcrab_platform::Capability::AppEqualizer)),
        CommandSpec {
            name: PRESET_RENAME.into(),
            description: format!(
                "Rename one of the user's own equalizer presets. Apps that use it keep it. \
                 {NOT_WRITTEN}"
            ),
            params: json!({
                "type": "object",
                "properties": { "preset": preset, "name": name },
                "required": ["preset", "name"],
                "x-positional": ["preset", "name"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All)
        .needs(Some(toolcrab_platform::Capability::AppEqualizer)),
        CommandSpec {
            name: PRESET_DELETE.into(),
            description: format!(
                "Delete one of the user's own equalizer presets. The apps that use it \
                 (`used_by`) and the master (`master`) keep its sound as their own curve \
                 or points, over the ones they had. {NOT_WRITTEN}"
            ),
            params: json!({
                "type": "object",
                "properties": { "preset": preset },
                "required": ["preset"],
                "x-positional": ["preset"],
            }),
            effect: Effect::Destructive,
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
                          the microphone is muted (null when the device has no mute control, or when it could not \
                          be read: then `output_mute_error` or `input_mute_error` says why), \
                          `output_balance` = the output device's balance, -100 to 100, as last read (null \
                          when it has none), `master_equalizer`, `master_equalizer_bands` and \
                          `master_equalizer_points` = the master equalizer as saved, with that choice's curve and points, \
                          `master_equalizer_saved` = the name of the user's own preset it plays (null \
                          for another choice), `master_equalizer_on` = the master plays; while false, apps without their own \
                          equalizer play flat (all five null where the per-app equalizer is not available)."
                .into(),
            params: json!({ "type": "object", "properties": {} }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        CommandSpec::without_params(
            OUTPUTS,
            "List the audio output devices and which one is the default. Each has `id` (stable), \
             `name` and `transport`. `default` is false for every device when the system has no \
             default one, and null when the default could not be read: then `default_error` says \
             why.",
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
    let refused = |refused| match refused {
        Refused::Logged(why) => Logged::mark(fail(why)),
        Refused::Unlogged(why) => fail(why),
    };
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
                .map_err(refused)?;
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
                .map_err(refused)?;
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
                .map_err(refused)?;
            Ok(row_json(shared, &changed, None))
        }
        MASTER_EQUALIZER => {
            require_master(shared).map_err(fail)?;
            let change = equalizer_change(shared, &command.args, false).map_err(fail)?;
            let master = shared
                .set_master_equalizer(|master| change.of_master(master), Apply::Wait)
                .map_err(refused)?;
            Ok(master_json(shared, Some(master)))
        }
        PRESETS => {
            if !running {
                bail!("per-app audio is not running");
            }
            require_equalizer(shared).map_err(fail)?;
            Ok(presets_json(shared))
        }
        PRESET_SAVE => save_preset(shared, &command.args).map_err(fail),
        PRESET_RENAME => {
            let name = command.args["name"].as_str().unwrap_or_default();
            let preset = preset_named(shared, &command.args["preset"]).map_err(fail)?;
            let renamed = shared
                .rename_preset(preset.id, name, &reserved_names(), Apply::Wait)
                .map_err(|error| fail(preset_error(error, name, "choose another name")))?;
            Ok(with_written(preset_json(&renamed.preset), renamed.written))
        }
        PRESET_DELETE => {
            let preset = preset_named(shared, &command.args["preset"]).map_err(fail)?;
            let deleted = shared
                .delete_preset(preset.id, Apply::Wait)
                .map_err(|error| fail(preset_error(error, &preset.name, "")))?;
            let answer = json!({
                "deleted": deleted.used.preset.name,
                "used_by": deleted.used.apps,
                "master": deleted.used.master,
            });
            Ok(with_written(answer, deleted.written))
        }
        MUTE => {
            let change = Change::Mute(command.args["muted"].as_bool().unwrap_or(true));
            let changed = shared
                .update(
                    app,
                    |setting| *setting = setting.changed(change),
                    Apply::Wait,
                )
                .map_err(refused)?;
            Ok(row_json(shared, &changed, None))
        }
        MUTE_ALL => {
            let muted = command.args["muted"].as_bool();
            let muted = shared.mute_all(muted, Apply::Wait).map_err(refused)?;
            Ok(json!({ "output_muted": muted }))
        }
        STATUS => {
            if !running {
                bail!("per-app audio is not running");
            }
            let master = require_equalizer(shared)
                .ok()
                .map(|()| shared.master_equalizer());
            let mut status = master_json(shared, master);
            status["master_equalizer_on"] = json!(master.map(|_| shared.master_on()));
            for (side, muted, error) in [
                (AudioSide::Output, "output_muted", "output_mute_error"),
                (AudioSide::Input, "input_muted", "input_mute_error"),
            ] {
                let mute = shared.answered_mute(side);
                status[muted] = json!(mute.value());
                if let Some(why) = mute.failure() {
                    status[error] = json!(why.to_string());
                }
            }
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
            let muted = shared.mic_mute(muted, Apply::Wait).map_err(refused)?;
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
                .map_err(refused)?;
            Ok(json!({ "default": device.uid, "name": device.name }))
        }
        APP_OUTPUT => {
            let wanted = command.args["device"].as_str().unwrap_or_default();
            let device = (!wanted.trim().eq_ignore_ascii_case("default")).then_some(wanted);
            let (bundle, route) = shared
                .set_app_output(app, device, Apply::Wait)
                .map_err(refused)?;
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
    let default = shared.answered_default(AudioSide::Output);
    Value::Array(
        shared
            .outputs()
            .iter()
            .map(|device| {
                let mut row = json!({
                    "id": device.uid,
                    "name": device.name,
                    "transport": transport_name(device.transport),
                    "default": default.uid() == Some(device.uid.as_str()),
                });
                if let Some(why) = default.failure() {
                    row["default"] = Value::Null;
                    row["default_error"] = json!(why.to_string());
                }
                row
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

/// Every preset id `audio.equalizer` takes: [`EqChoice::ids`] and [`FOLLOW_ID`].
fn app_preset_ids() -> Vec<&'static str> {
    EqChoice::ids().into_iter().chain([FOLLOW_ID]).collect()
}

/// A `bands` parameter; `whose` names the curve, `with` tells what it goes with.
fn bands_param(whose: &str, with: &str) -> Value {
    json!({
        "anyOf": [
            { "type": "array", "items": { "type": "integer", "minimum": -MAX_DB, "maximum": MAX_DB }, "minItems": BANDS, "maxItems": BANDS },
            { "type": "string" },
        ],
        "description": format!("{whose}: 10 whole dB values, -12 to 12, lowest band (31 Hz) first; \
                                an array, or the numbers joined with commas. {with}"),
    })
}

/// A `points` parameter; `whose` names the points, `with` tells what they go with.
fn points_param(whose: &str, with: &str) -> Value {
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
                                array, or text such as 100:3,2500:-4:2,60:5:0.7:low_shelf (hz:db[:q[:kind]]). {with}"),
    })
}

/// Refused unless `band` is below [`BANDS`].
pub(crate) fn check_band(band: usize) -> Result<(), String> {
    if band < BANDS {
        Ok(())
    } else {
        Err(format!("no equalizer band {band}; use 0 to {}", BANDS - 1))
    }
}

/// Exactly [`BANDS`] values as a curve.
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
    /// The app follows the master again ([`FOLLOW_ID`]).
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

    /// Never `Follow`: [`equalizer_change`] refuses it for the master.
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
/// for: `preset`, `saved` (alone), `bands` (alone or with `custom`) or `points` (alone or with
/// `points`; none of them alone only removes the kept ones); a value outside its range is refused.
pub(crate) fn equalizer_change(
    shared: &Shared,
    args: &Value,
    follow: bool,
) -> Result<EqCommand, String> {
    require_equalizer(shared)?;
    let preset = args["preset"].as_str();
    let given = |key: &str| args.get(key).filter(|value| !value.is_null());
    if let Some(saved) = given("saved") {
        if ["preset", "bands", "points"]
            .into_iter()
            .any(|key| given(key).is_some())
        {
            return Err("`saved` goes alone, without `preset`, `bands` and `points`".to_string());
        }
        return preset_named(shared, saved).map(|preset| EqCommand::Choice(preset.saved().into()));
    }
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
                None => Err("give `preset`, `saved`, `bands` or `points`".to_string()),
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

/// The names no preset of the user may take, on screen or in a command: every word `preset`
/// takes, `saved`, and the built-in chips' labels in the current language.
pub(crate) fn reserved_names() -> Vec<String> {
    reserved_names_in(&i18n::locale())
}

/// [`reserved_names`] with the labels of `locale`. Each label's key ends in the choice's id.
fn reserved_names_in(locale: &str) -> Vec<String> {
    app_preset_ids()
        .into_iter()
        .flat_map(|id| {
            let label = i18n::text_in(locale, &format!("audio.equalizer.{id}"), &[]);
            [id.to_string(), label]
        })
        .chain(["saved".to_string()])
        .collect()
}

/// The user's preset named by the argument `name`, ignoring case.
fn preset_named(shared: &Shared, name: &Value) -> Result<Preset, String> {
    require_equalizer(shared)?;
    let name = name.as_str().unwrap_or_default();
    let presets = shared.presets();
    presets.by_name(name).cloned().ok_or_else(|| {
        let names: Vec<String> = presets
            .list()
            .iter()
            .map(|preset| format!("{:?}", preset.name))
            .collect();
        if names.is_empty() {
            format!(
                "no saved equalizer preset {name:?}; there are none yet, save one with {PRESET_SAVE}"
            )
        } else {
            format!(
                "no saved equalizer preset {name:?}; use one of: {}",
                names.join(", ")
            )
        }
    })
}

/// The one source `audio.preset_save` is given; `master: false` is none.
fn preset_source(args: &Value) -> Result<PresetSource<'_>, String> {
    let given = |key: &str| args.get(key).filter(|value| !value.is_null());
    let bands = |bands| band_values(bands).map(|curve| SavedCurve::Bands(curve.map(band_db)));
    let points = |points| point_values(points).map(SavedCurve::Points);
    let sources = [
        given("app").map(|app| Ok(PresetSource::App(app.as_str().unwrap_or_default()))),
        (args["master"] == true).then_some(Ok(PresetSource::Master)),
        given("bands").map(|value| bands(value).map(PresetSource::Curve)),
        given("points").map(|value| points(value).map(PresetSource::Curve)),
    ];
    let mut sources = sources.into_iter().flatten();
    match (sources.next(), sources.next()) {
        (Some(source), None) => source,
        _ => Err("give exactly one of `app`, `master`, `bands` or `points`".to_string()),
    }
}

/// `audio.preset_save`: a new preset, or with `replace` another curve for the one of that name.
/// An error means that nothing was stored.
fn save_preset(shared: &Shared, args: &Value) -> Result<Value, String> {
    let name = args["name"].as_str().unwrap_or_default();
    let source = preset_source(args)?;
    let before = shared.presets();
    let saved = match before.by_name(name).filter(|_| args["replace"] == true) {
        Some(old) => shared.replace_preset(old.id, source, Apply::Wait),
        None => shared.save_preset(name, source, &reserved_names(), Apply::Wait),
    };
    let saved =
        saved.map_err(|error| preset_error(error, name, "pass `replace` to overwrite it"))?;
    let mut answer = preset_json(&saved.preset);
    if let Some(note) = saved.source {
        answer["not_playing"] = json!({ "why": note.why, "in_use": note.in_use });
    }
    Ok(with_written(answer, saved.written))
}

/// `answer` with `"written": false` when the change did not reach the file; a written one has
/// no such field.
fn with_written(mut answer: Value, written: bool) -> Value {
    if !written {
        answer["written"] = json!(false);
    }
    answer
}

/// `error` for a preset to be named `name`, in plain English; `taken` is what to do about a
/// taken name.
fn preset_error(error: PresetChangeError, name: &str, taken: &str) -> String {
    let error = match error {
        PresetChangeError::Preset(error) => error,
        PresetChangeError::Flat => {
            return "nothing to save: the equalizer is flat; change the curve first".into();
        }
        PresetChangeError::Refused(why) => return why,
    };
    match error {
        PresetError::Empty => "the preset name is empty".into(),
        PresetError::TooLong => {
            format!("the preset name is too long; use at most {MAX_NAME_CHARS} characters")
        }
        PresetError::Control => "the preset name has a control character; leave it out".into(),
        PresetError::Taken(old) => format!("a preset named {old:?} already exists; {taken}"),
        PresetError::Reserved => format!(
            "the name {name:?} is reserved for the built-in equalizer choices; choose another name"
        ),
        PresetError::Full => format!(
            "there are already {MAX_PRESETS} presets, the limit; delete one with {PRESET_DELETE} \
             or overwrite one with `replace`"
        ),
        PresetError::Unknown => PRESET_GONE.into(),
    }
}

/// A `bands` argument: an array of integers or the numbers joined with commas, [`BANDS`] of them,
/// each -12 to 12.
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

/// A `points` argument: an array of `{hz, db, q, kind}` or `hz:db[:q[:kind]]` joined with commas,
/// at most [`BANDS`] of them and maybe none, each value in its range.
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

/// [`band_of_json`], refusing a key it would ignore.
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

/// One preset in command results: its name with `bands` or `points`.
fn preset_json(preset: &Preset) -> Value {
    match preset.curve {
        SavedCurve::Bands(bands) => json!({ "name": preset.name, "bands": bands }),
        SavedCurve::Points(points) => json!({ "name": preset.name, "points": points.to_json() }),
    }
}

fn presets_json(shared: &Shared) -> Value {
    let uses = shared.preset_uses().into_iter();
    uses.map(|used| {
        let mut value = preset_json(&used.preset);
        value["used_by"] = json!(used.apps);
        value["master"] = json!(used.master);
        value
    })
    .collect()
}

/// The name of the user's preset `choice` is; `None` for any other choice.
fn saved_name(shared: &Shared, choice: Option<EqChoice>) -> Option<String> {
    let Some(EqChoice::Saved(saved)) = choice else {
        return None;
    };
    let presets = shared.presets();
    presets.get(saved.id).map(|preset| preset.name.clone())
}

/// The master equalizer in command results (`None`: no app equalizer here).
fn master_json(shared: &Shared, master: Option<EqSetting>) -> Value {
    json!({
        "master_equalizer": master.map(|master| master.choice.id()),
        "master_equalizer_saved": saved_name(shared, master.map(|master| master.choice)),
        "master_equalizer_bands": master.map(|master| master.bands()),
        "master_equalizer_points": master.map(|master| master.playing_points().to_json()),
    })
}

/// [`app_json`] at the rate the app's equalizer runs at now, with the name of the preset it
/// chose.
fn row_json(
    shared: &Shared,
    app: &AudioApp,
    levels: Option<toolcrab_platform::TapLevels>,
) -> Value {
    let rate = app.key().and_then(|id| shared.equalizer_rate(&id));
    let mut value = app_json(app, levels, rate);
    value["equalizer_saved"] = json!(saved_name(shared, app.equalizer_own));
    value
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{Setup, native_boost, saved_setup, setup, started};
    use toolcrab_platform::{Capability, Support, TapError};

    const MUSIC: &str = "com.apple.Music";
    const NIGHT: [i8; BANDS] = [-3, 4, 0, 0, 0, 12, -12, 0, 1, 2];

    /// Started, the master on and flat.
    fn running(name: &str) -> Setup {
        let mut setup = setup(name);
        setup.handle.set_master_equalizer_on(true);
        started(&mut setup);
        setup
    }

    /// `running` with the presets "Night" (ten bands) and "Desk" (points), which nothing plays.
    fn with_presets(name: &str) -> Setup {
        let mut setup = running(name);
        ok(
            &mut setup,
            PRESET_SAVE,
            json!({ "name": "Night", "bands": NIGHT }),
        );
        let points = "100:3,2500:-4.5:2";
        ok(
            &mut setup,
            PRESET_SAVE,
            json!({ "name": "Desk", "points": points }),
        );
        setup
    }

    fn desk_points() -> Value {
        json!([
            { "hz": 100, "db": 3.0, "q": 1.0, "kind": "peak" },
            { "hz": 2500, "db": -4.5, "q": 2.0, "kind": "peak" },
        ])
    }

    fn run(setup: &mut Setup, name: &str, args: Value) -> Result<Value, String> {
        let answer = setup.registry.dispatch(Command::new(name, args));
        answer.map_err(|error| error.message)
    }

    #[track_caller]
    fn ok(setup: &mut Setup, name: &str, args: Value) -> Value {
        run(setup, name, args).unwrap()
    }

    #[track_caller]
    fn refused(setup: &mut Setup, name: &str, args: Value) -> String {
        run(setup, name, args).unwrap_err()
    }

    /// The row of `app` in `audio.list`.
    fn row(setup: &mut Setup, app: &str) -> Value {
        let rows = ok(setup, LIST, json!({}));
        let mut rows = rows.as_array().unwrap().iter();
        rows.find(|row| row["name"] == app).unwrap().clone()
    }

    fn names(setup: &Setup) -> Vec<String> {
        let presets = setup.handle.presets();
        presets
            .list()
            .iter()
            .map(|preset| preset.name.clone())
            .collect()
    }

    #[test]
    fn a_preset_is_saved_from_exactly_one_source() {
        let mut setup = running("cmd-presets-sources");
        ok(
            &mut setup,
            EQUALIZER,
            json!({ "app": "Music", "bands": NIGHT }),
        );
        ok(
            &mut setup,
            MASTER_EQUALIZER,
            json!({ "bands": vec![2; BANDS] }),
        );
        let sources = [
            ("app", json!("Music")),
            ("master", json!(true)),
            ("bands", json!("1,2,3,4,5,6,7,8,9,10")),
            ("points", json!("100:3,2500:-4.5:2")),
        ];
        let one = "give exactly one of `app`, `master`, `bands` or `points`";
        for none in [
            json!({ "name": "New" }),
            json!({ "name": "New", "master": false }),
            json!({ "name": "New", "replace": true }),
        ] {
            assert_eq!(
                refused(&mut setup, PRESET_SAVE, none.clone()),
                one,
                "{none}"
            );
        }
        for (index, (first, value)) in sources.iter().enumerate() {
            for (second, other) in &sources[index + 1..] {
                let mut args = json!({ "name": "New" });
                args[first] = value.clone();
                args[second] = other.clone();
                assert_eq!(
                    refused(&mut setup, PRESET_SAVE, args),
                    one,
                    "{first}, {second}"
                );
            }
        }
        assert_eq!(names(&setup), Vec::<String>::new());

        let expected = [
            json!({ "name": "By app", "bands": NIGHT }),
            json!({ "name": "By master", "bands": vec![2; BANDS] }),
            json!({ "name": "By bands", "bands": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] }),
            json!({ "name": "By points", "points": desk_points() }),
        ];
        for ((source, value), saved) in sources.into_iter().zip(expected) {
            let mut args = json!({ "name": saved["name"], "master": false });
            args[source] = value;
            assert_eq!(ok(&mut setup, PRESET_SAVE, args), saved);
        }
        assert_eq!(row(&mut setup, "Music")["equalizer_saved"], "By app");
        let status = ok(&mut setup, STATUS, json!({}));
        assert_eq!(status["master_equalizer_saved"], "By master");
    }

    #[test]
    fn a_curve_out_of_range_is_not_saved_and_only_an_app_or_the_master_must_not_be_flat() {
        let mut setup = running("cmd-presets-values");
        for (key, value, word) in [
            ("bands", json!("13,0,0,0,0,0,0,0,0,0"), "from -12 to 12"),
            ("bands", json!("1,2,3"), "10 whole numbers"),
            ("points", json!("19:3"), "point 1"),
            ("app", json!("Nobody"), "no app `Nobody`"),
        ] {
            let mut args = json!({ "name": "New" });
            args[key] = value;
            let error = refused(&mut setup, PRESET_SAVE, args);
            assert!(error.contains(word), "{key}: {error}");
        }
        for source in [json!({ "app": "Music" }), json!({ "master": true })] {
            let mut args = source;
            args["name"] = json!("New");
            assert_eq!(
                refused(&mut setup, PRESET_SAVE, args),
                "nothing to save: the equalizer is flat; change the curve first"
            );
        }
        assert_eq!(names(&setup), Vec::<String>::new());
        let limits = [-12, 12, 0, 0, 0, 0, 0, 0, 0, 0];
        for (name, bands) in [("Flat one", [0; BANDS]), ("Limits", limits)] {
            let saved = ok(
                &mut setup,
                PRESET_SAVE,
                json!({ "name": name, "bands": bands }),
            );
            assert_eq!(saved, json!({ "name": name, "bands": bands }));
        }
        let empty = json!({ "name": "No points", "points": [] });
        assert_eq!(ok(&mut setup, PRESET_SAVE, empty.clone()), empty);
    }

    #[test]
    fn a_taken_name_is_overwritten_only_with_replace_and_its_users_play_the_new_curve() {
        let mut setup = with_presets("cmd-presets-replace");
        ok(
            &mut setup,
            EQUALIZER,
            json!({ "app": "Music", "saved": "Night" }),
        );
        let new = vec![5; BANDS];
        for replace in [json!(null), json!(false)] {
            let mut args = json!({ "name": " night ", "bands": new });
            if !replace.is_null() {
                args["replace"] = replace;
            }
            assert_eq!(
                refused(&mut setup, PRESET_SAVE, args),
                "a preset named \"Night\" already exists; pass `replace` to overwrite it"
            );
        }
        assert_eq!(row(&mut setup, "Music")["equalizer_bands"], json!(NIGHT));

        let args = json!({ "name": " night ", "bands": new, "replace": true });
        let replaced = ok(&mut setup, PRESET_SAVE, args);
        assert_eq!(replaced, json!({ "name": "Night", "bands": new }));
        assert_eq!(names(&setup), ["Night", "Desk"], "in its place");
        assert_eq!(row(&mut setup, "Music")["equalizer_bands"], json!(new));

        let args = json!({ "name": "Free", "bands": new, "replace": true });
        ok(&mut setup, PRESET_SAVE, args);
        assert_eq!(
            names(&setup),
            ["Night", "Desk", "Free"],
            "nothing to replace"
        );
    }

    #[test]
    fn saved_plays_a_preset_by_name_and_only_alone() {
        let mut setup = with_presets("cmd-presets-use");
        for (command, base) in [
            (EQUALIZER, json!({ "app": "Music" })),
            (MASTER_EQUALIZER, json!({})),
        ] {
            for (key, value) in [
                ("preset", json!("custom")),
                ("bands", json!(NIGHT)),
                ("points", json!([])),
            ] {
                let mut args = base.clone();
                args["saved"] = json!("Night");
                args[key] = value;
                assert_eq!(
                    refused(&mut setup, command, args),
                    "`saved` goes alone, without `preset`, `bands` and `points`",
                    "{command} {key}"
                );
            }
            let mut unknown = base.clone();
            unknown["saved"] = json!("Nihgt");
            assert_eq!(
                refused(&mut setup, command, unknown),
                "no saved equalizer preset \"Nihgt\"; use one of: \"Night\", \"Desk\"",
                "{command}"
            );
            let mut word = base.clone();
            word["preset"] = json!("Night");
            refused(&mut setup, command, word);
        }
        assert_eq!(row(&mut setup, "Music")["equalizer"], "default");

        let night = json!({ "app": "Music", "saved": "  NIGHT" });
        let music = ok(&mut setup, EQUALIZER, night);
        assert_eq!(row(&mut setup, "Music")["equalizer_saved"], "Night");
        assert_eq!(
            [&music["equalizer"], &music["equalizer_saved"]],
            ["saved", "Night"]
        );
        assert_eq!(music["equalizer_bands"], json!(NIGHT));
        assert_eq!(music["equalizer_points"], json!([]));
        let master = ok(&mut setup, MASTER_EQUALIZER, json!({ "saved": "desk" }));
        assert_eq!(
            master,
            json!({
                "master_equalizer": "saved",
                "master_equalizer_saved": "Desk",
                "master_equalizer_bands": vec![0; BANDS],
                "master_equalizer_points": desk_points(),
            })
        );
    }

    #[test]
    fn the_presets_the_list_and_the_status_name_what_each_plays() {
        let mut setup = running("cmd-presets-json");
        assert_eq!(ok(&mut setup, PRESETS, json!({})), json!([]));
        let none = refused(&mut setup, PRESET_DELETE, json!({ "preset": "Night" }));
        assert_eq!(
            none,
            "no saved equalizer preset \"Night\"; there are none yet, save one with \
             audio.preset_save"
        );
        drop(setup);

        let mut setup = with_presets("cmd-presets-json-two");
        ok(
            &mut setup,
            EQUALIZER,
            json!({ "app": "Music", "saved": "Desk" }),
        );
        ok(&mut setup, MASTER_EQUALIZER, json!({ "saved": "Night" }));
        assert_eq!(
            ok(&mut setup, PRESETS, json!({})),
            json!([
                { "name": "Night", "bands": NIGHT, "used_by": [], "master": true },
                { "name": "Desk", "points": desk_points(), "used_by": [MUSIC], "master": false },
            ])
        );
        let music = row(&mut setup, "Music");
        assert_eq!(
            [&music["equalizer"], &music["equalizer_saved"]],
            ["saved", "Desk"]
        );
        assert_eq!(music["equalizer_bands"], json!(vec![0; BANDS]));
        assert_eq!(music["equalizer_points"], desk_points());
        let follower = row(&mut setup, "Browser");
        assert_eq!(follower["equalizer"], "default");
        assert_eq!(follower["equalizer_saved"], json!(null), "the master's");
        assert_eq!(follower["equalizer_bands"], json!(NIGHT));
        let status = ok(&mut setup, STATUS, json!({}));
        assert_eq!(status["master_equalizer"], "saved");
        assert_eq!(status["master_equalizer_saved"], "Night");
        assert_eq!(status["master_equalizer_bands"], json!(NIGHT));
        assert_eq!(status["master_equalizer_points"], json!([]));

        ok(&mut setup, MASTER_EQUALIZER, json!({ "preset": "rock" }));
        let status = ok(&mut setup, STATUS, json!({}));
        assert_eq!(status["master_equalizer_saved"], json!(null));
    }

    #[test]
    fn a_rename_takes_a_free_name_of_1_to_24_characters() {
        let mut setup = with_presets("cmd-presets-rename");
        ok(
            &mut setup,
            EQUALIZER,
            json!({ "app": "Music", "saved": "Night" }),
        );
        let long = "ї".repeat(MAX_NAME_CHARS + 1);
        let reserved = |name: &str| {
            format!(
                "the name {name:?} is reserved for the built-in equalizer choices; choose \
                 another name"
            )
        };
        for (name, why) in [
            ("bass_boost", reserved("bass_boost")),
            ("Bass Boost", reserved("Bass Boost")),
            ("Saved", reserved("Saved")),
            (" ", "the preset name is empty".into()),
            (
                &long,
                "the preset name is too long; use at most 24 characters".into(),
            ),
            (
                "a\u{7}b",
                "the preset name has a control character; leave it out".into(),
            ),
        ] {
            for (command, args) in [
                (PRESET_RENAME, json!({ "preset": "Night", "name": name })),
                (PRESET_SAVE, json!({ "name": name, "bands": NIGHT })),
            ] {
                assert_eq!(refused(&mut setup, command, args), why, "{command}");
            }
        }
        assert_eq!(
            refused(
                &mut setup,
                PRESET_RENAME,
                json!({ "preset": "Night", "name": "DESK" })
            ),
            "a preset named \"Desk\" already exists; choose another name"
        );
        assert_eq!(names(&setup), ["Night", "Desk"]);

        let longest = "ї".repeat(MAX_NAME_CHARS);
        for name in ["NIGHT", "N", &longest] {
            let old = names(&setup)[0].to_lowercase();
            let args = json!({ "preset": old, "name": name });
            let renamed = ok(&mut setup, PRESET_RENAME, args);
            assert_eq!(renamed, json!({ "name": name, "bands": NIGHT }));
            assert_eq!(row(&mut setup, "Music")["equalizer_saved"], name);
        }
        let gone = json!({ "preset": "Night", "name": "Other" });
        let error = refused(&mut setup, PRESET_RENAME, gone);
        assert!(
            error.ends_with(&format!("use one of: {longest:?}, \"Desk\"")),
            "{error}"
        );
    }

    #[test]
    fn a_delete_tells_who_used_the_preset_and_they_keep_the_sound() {
        let mut setup = with_presets("cmd-presets-delete");
        ok(
            &mut setup,
            EQUALIZER,
            json!({ "app": "Music", "saved": "Night" }),
        );
        ok(&mut setup, MASTER_EQUALIZER, json!({ "saved": "Night" }));
        assert_eq!(
            ok(&mut setup, PRESET_DELETE, json!({ "preset": "night" })),
            json!({ "deleted": "Night", "used_by": [MUSIC], "master": true })
        );
        let music = row(&mut setup, "Music");
        assert_eq!(music["equalizer"], "custom");
        assert_eq!(music["equalizer_saved"], json!(null));
        assert_eq!(music["equalizer_bands"], json!(NIGHT));
        assert_eq!(
            ok(&mut setup, PRESET_DELETE, json!({ "preset": "Desk" })),
            json!({ "deleted": "Desk", "used_by": [], "master": false })
        );
        assert_eq!(ok(&mut setup, PRESETS, json!({})), json!([]));
    }

    #[test]
    fn the_12th_preset_is_saved_and_the_13th_only_as_a_replacement() {
        let mut setup = running("cmd-presets-full");
        for number in 1..=MAX_PRESETS {
            let args = json!({ "name": format!("P{number}"), "bands": NIGHT });
            ok(&mut setup, PRESET_SAVE, args);
        }
        for replace in [false, true] {
            let args = json!({ "name": "P13", "bands": NIGHT, "replace": replace });
            assert_eq!(
                refused(&mut setup, PRESET_SAVE, args),
                "there are already 12 presets, the limit; delete one with audio.preset_delete or \
                 overwrite one with `replace`"
            );
        }
        let args = json!({ "name": "P12", "bands": vec![1; BANDS], "replace": true });
        ok(&mut setup, PRESET_SAVE, args);
        assert_eq!(names(&setup).len(), MAX_PRESETS);
    }

    /// Saves from Music and from the master, as a new preset "New" and over "Night", in a setup
    /// that `prepare` keeps from playing. Each is stored, and the answer has `not_playing` with
    /// `in_use` and a reason that contains `why`.
    fn stored_but_not_playing(name: &str, prepare: impl Fn(&Setup), why: &str, in_use: bool) {
        let cases = [
            ("app", false),
            ("app", true),
            ("master", false),
            ("master", true),
        ];
        for (index, (source, replace)) in cases.into_iter().enumerate() {
            let mut setup = with_presets(&format!("{name}-{index}"));
            prepare(&setup);
            let loud = [4; BANDS];
            setup.handle.set_master_equalizer_bands(&loud).unwrap();
            crate::tests::drained(&setup);
            let what = format!("{source} {replace}");
            let preset = if replace { "Night" } else { "New" };
            let mut args = json!({ "name": preset, "replace": replace });
            args[source] = if source == "app" {
                json!("Music")
            } else {
                json!(true)
            };

            let mut answer = ok(&mut setup, PRESET_SAVE, args);
            let note = answer.as_object_mut().unwrap().remove("not_playing");
            let note = note.unwrap_or_else(|| panic!("{what}: no note"));
            assert_eq!(answer, json!({ "name": preset, "bands": loud }), "{what}");
            assert_eq!(note["in_use"], in_use, "{what}");
            assert!(
                note["why"].as_str().unwrap().contains(why),
                "{what}: {note}"
            );
            assert_eq!(note.as_object().unwrap().len(), 2, "{what}: {note}");

            let presets = ok(&mut setup, PRESETS, json!({}));
            let mut presets = presets.as_array().unwrap().iter();
            let listed = presets.find(|listed| listed["name"] == preset).unwrap();
            assert_eq!(listed["bands"], json!(loud), "{what}");
            let (app, master) = (source == "app" && in_use, source == "master" && in_use);
            let users = if app { json!([MUSIC]) } else { json!([]) };
            assert_eq!(listed["used_by"], users, "{what}");
            assert_eq!(listed["master"], master, "{what}");
        }
    }

    #[test]
    fn a_preset_its_source_was_refused_a_tap_for_is_answered_as_stored_and_not_in_use() {
        let refuse = |setup: &Setup| {
            setup.source.fail_taps(Some(TapError::Refused {
                step: "create the tap",
                status: -50,
            }));
        };
        stored_but_not_playing("cmd-presets-tap", refuse, "create the tap", false);
    }

    #[test]
    fn without_an_output_device_a_saved_preset_is_answered_as_stored_and_in_use() {
        let unplug = |setup: &Setup| setup.source.emit(crate::tests::scene(), None);
        let why = "there is no audio output device";
        stored_but_not_playing("cmd-presets-no-output", unplug, why, true);
    }

    #[test]
    fn an_output_device_that_cannot_be_read_is_answered_with_the_systems_error() {
        let unread = |setup: &Setup| {
            let step = "find the default output device";
            let failed = TapError::Failed { step, status: -50 };
            let side = toolcrab_platform::AudioSide::Output;
            setup.source.fail_lookup(side, Some(failed));
            setup.source.emit(crate::tests::scene(), Some("speakers"));
        };
        let why = "the audio system could not find the default output device (error 0xffffffce)";
        stored_but_not_playing("cmd-presets-unread-output", unread, why, true);
    }

    #[test]
    fn saving_from_an_app_the_master_leaves_out_takes_the_masters_curve() {
        let mut setup = running("cmd-presets-left-out");
        crate::tests::plays_to(&setup, &[(200, "desk")], Some("speakers"));
        let loud = [4; BANDS];
        setup.handle.set_master_equalizer_bands(&loud).unwrap();
        crate::tests::drained(&setup);
        let before = row(&mut setup, "Music");
        assert_eq!(before["master_left_out"], true);
        assert_eq!(before["equalizer_bands"], json!(vec![0; BANDS]));

        let args = json!({ "name": "New", "app": "Music" });
        let saved = ok(&mut setup, PRESET_SAVE, args);
        assert_eq!(saved, json!({ "name": "New", "bands": loud }));
        let after = row(&mut setup, "Music");
        assert_eq!(after["equalizer_saved"], "New");
        assert_eq!(after["equalizer_bands"], json!(loud), "it plays it");
    }

    #[test]
    fn a_save_that_stores_nothing_is_an_error() {
        let mut setup = with_presets("cmd-presets-nothing-stored");
        let unknown = json!({ "name": "Other", "app": "Nobody" });
        refused(&mut setup, PRESET_SAVE, unknown);
        assert_eq!(names(&setup), ["Night", "Desk"]);
    }

    #[test]
    fn each_preset_change_tells_when_it_did_not_reach_the_file() {
        let mut setup = with_presets("cmd-presets-written");
        crate::tests::drained(&setup);
        let file = setup.dir.path().join("volumes.json");
        for blocked in [true, false] {
            if blocked {
                std::fs::remove_file(&file).unwrap();
                std::fs::create_dir_all(file.join("blocked")).unwrap();
            } else {
                std::fs::remove_dir_all(&file).unwrap();
            }
            let new = json!({ "name": "New", "bands": NIGHT });
            let over = json!({ "name": "New", "bands": vec![1; BANDS], "replace": true });
            for (command, args) in [
                (PRESET_SAVE, new),
                (PRESET_SAVE, over),
                (PRESET_RENAME, json!({ "preset": "New", "name": "Newer" })),
                (PRESET_DELETE, json!({ "preset": "Newer" })),
            ] {
                let answer = ok(&mut setup, command, args);
                let told = blocked.then(|| json!(false));
                assert_eq!(answer.get("written"), told.as_ref(), "{command}: {answer}");
            }
            assert_eq!(names(&setup), ["Night", "Desk"]);
        }
    }

    #[test]
    fn every_built_in_word_and_label_is_reserved_in_the_language_shown() {
        for locale in i18n::available() {
            let names = reserved_names_in(locale);
            for id in app_preset_ids().into_iter().chain(["saved"]) {
                assert!(names.iter().any(|name| name == id), "{locale}: {id}");
            }
            for key in ["default", "flat", "bass_boost", "vocal", "custom", "points"] {
                let label = i18n::text_in(locale, &format!("audio.equalizer.{key}"), &[]);
                assert!(names.contains(&label), "{locale}: {label}");
            }
            assert!(
                !names.iter().any(|name| name.contains("audio.equalizer")),
                "{locale}: a key without a text: {names:?}"
            );
        }
        assert_ne!(reserved_names_in("en"), reserved_names_in("uk"));
        assert_eq!(reserved_names(), reserved_names_in(&i18n::locale()));
        let shown = crate::ui::logic::EqShown::of_app(&crate::tests::music(&running("cmd-chips")));
        let none = crate::service::Presets::default();
        for (chip, _) in shown.chips(crate::ui::eq_mode::EqMode::Sliders, &none) {
            let label = chip.label(&none);
            assert!(reserved_names().contains(&label), "{label}");
        }
    }

    #[test]
    fn default_is_a_choice_of_an_app_alone_and_never_with_a_curve() {
        let setup = running("cmd-default");
        let change = |args: Value, follow| equalizer_change(&setup.handle.shared, &args, follow);
        let alone = json!({ "preset": "default" });
        let with_curve = json!({ "preset": "default", "bands": NIGHT });
        assert_eq!(change(alone.clone(), true), Ok(EqCommand::Follow));
        let error = change(with_curve.clone(), true).unwrap_err();
        assert!(error.starts_with("`bands` goes only with"), "{error}");
        for args in [alone, with_curve] {
            let error = change(args, false).unwrap_err();
            assert!(
                error.starts_with("unknown equalizer preset \"default\""),
                "{error}"
            );
        }
    }

    #[test]
    fn a_curve_parameter_tells_what_it_goes_with_in_each_command() {
        let specs = specs();
        let told = |command: &str, key: &str| {
            let spec = specs.iter().find(|spec| spec.name == command).unwrap();
            let parameter = &spec.params["properties"][key];
            assert_eq!(parameter["anyOf"].as_array().unwrap().len(), 2, "{command}");
            parameter["description"].as_str().unwrap().to_string()
        };
        for command in [EQUALIZER, MASTER_EQUALIZER] {
            assert!(told(command, "bands").ends_with("Only with `preset` `custom`, or alone."));
            assert!(told(command, "points").contains("An empty list alone removes them all"));
        }
        for key in ["bands", "points"] {
            let told = told(PRESET_SAVE, key);
            assert!(told.ends_with("Not with another source."), "{told}");
            assert!(!told.contains("`preset`"), "{told}");
        }
        assert!(told(PRESET_SAVE, "points").contains("An empty list saves a flat preset."));
    }

    #[test]
    fn without_an_app_equalizer_no_command_tells_or_changes_a_preset() {
        let file = r#"{"version":1,"apps":{},"equalizer_presets":[{"id":1,"name":"Night","bands":[1,1,1,1,1,1,1,1,1,1]}]}"#;
        let absent = native_boost().with(Capability::AppEqualizer, Support::Absent);
        let mut setup = saved_setup("cmd-presets-absent", file, absent);
        started(&mut setup);
        for (command, args) in [
            (PRESETS, json!({})),
            (PRESET_SAVE, json!({ "name": "New", "bands": NIGHT })),
            (
                PRESET_SAVE,
                json!({ "name": "Night", "bands": NIGHT, "replace": true }),
            ),
            (PRESET_RENAME, json!({ "preset": "Night", "name": "New" })),
            (PRESET_DELETE, json!({ "preset": "Nihgt" })),
            (EQUALIZER, json!({ "app": "Music", "saved": "Night" })),
        ] {
            let error = refused(&mut setup, command, args.clone());
            assert!(error.contains("`app_equalizer`"), "{command}: {error}");
            let command = Command::new(command, args);
            let what = format!("{command:?}");
            let error = handle(&setup.handle.shared, true, command).unwrap_err();
            let why = "an equalizer for one app";
            assert!(error.to_string().contains(why), "{what}: {error}");
        }
        assert_eq!(names(&setup), ["Night"]);
        let status = ok(&mut setup, STATUS, json!({}));
        assert_eq!(status["master_equalizer_saved"], json!(null));
    }
}
