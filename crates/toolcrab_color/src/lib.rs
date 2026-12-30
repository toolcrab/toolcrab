//! Colour picker: the system loupe, several text formats, a contrast check and a history, saved
//! under `<app data>/color/`. [`service`] holds the logic and must not import gpui; [`ui`] holds
//! the section and the quick-strip button.

pub mod service;
pub mod ui;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::{Value, json};
use toolcrab_core::notice::Notifier;
use toolcrab_core::{Command, CommandSpec, Effect, Feature, LogArgs, Logged};

use service::color::{Rgb, contrast, levels};
use service::format::{Format, parse};
use service::history::Store;
use service::{PickState, Picker, Shared, SystemPicker};

pub use service::settings::{ColorSettings, specs as settings};

pub const ID: &str = "color";
pub const PICK: &str = "color.pick";
pub const PICK_STATUS: &str = "color.pick_status";
pub const CURRENT: &str = "color.current";
pub const HISTORY: &str = "color.history";
pub const CONVERT: &str = "color.convert";
pub const CONTRAST: &str = "color.contrast";
pub const CLEAR: &str = "color.clear";
pub const SET: &str = "color.set";
pub const REMOVE: &str = "color.remove";
pub const COPY: &str = "color.copy";

/// How long after the popover or island was told to close the loupe starts, so it never
/// samples our own panel.
pub const PANEL_CLOSE_DELAY: Duration = Duration::from_millis(200);

/// The feature. Running means the loupe, the commands and the history work.
pub struct ColorFeature {
    shared: Arc<Shared>,
    picker: Box<dyn Picker>,
    /// Tests run on a fake pasteboard and a temp dir.
    #[cfg(test)]
    fake: Option<(service::tests::FakePasteboard, std::path::PathBuf)>,
}

impl Default for ColorFeature {
    fn default() -> Self {
        Self {
            shared: Arc::default(),
            picker: Box::new(SystemPicker),
            #[cfg(test)]
            fake: None,
        }
    }
}

impl ColorFeature {
    /// Shows the "picked" notice through `notifier`.
    pub fn with_notifier(self, notifier: Notifier) -> Self {
        self.shared.set_notifier(notifier);
        self
    }

    pub fn color_handle(&self) -> ColorHandle {
        ColorHandle {
            shared: self.shared.clone(),
        }
    }
}

/// Cheap-to-clone access for the UI (reads; changes go through the commands).
#[derive(Clone)]
pub struct ColorHandle {
    shared: Arc<Shared>,
}

impl ColorHandle {
    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    /// Applies `[color]`.
    pub fn set_settings(&self, settings: ColorSettings) {
        self.shared.set_settings(settings);
    }

    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        self.shared.set_on_change(Arc::new(callback));
    }
}

fn color_param(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn format_param() -> Value {
    let names: Vec<&str> = Format::ALL.iter().map(|format| format.name()).collect();
    json!({ "type": "string", "enum": names, "description": "One format instead of the listed ones." })
}

fn specs() -> Vec<CommandSpec> {
    let one_color = |name: &str, description: &str, effect: Effect| CommandSpec {
        name: name.into(),
        description: description.into(),
        params: json!({
            "type": "object",
            "properties": { "color": color_param("A colour in any format, such as #1e90ff or hsl(210 100% 56%).") },
            "required": ["color"],
            "x-positional": ["color"],
        }),
        effect,
        rules: Default::default(),
    };
    vec![
        CommandSpec::without_params(
            PICK,
            "Pick a colour from the screen with the colour loupe. The picked colour becomes current \
             and is copied. Waits for the click and returns the colour, `cancelled` after Esc, or an \
             error saying why the pick failed.",
            Effect::Changes,
        )
        .clears_screen(PANEL_CLOSE_DELAY)
        .logs(LogArgs::All),
        CommandSpec {
            name: PICK_STATUS.into(),
            description: "Show where a colour pick stands. `pick` is its number from color.pick.".into(),
            params: json!({
                "type": "object",
                "properties": { "pick": { "type": "integer", "minimum": 1, "description": "The pick number." } },
                "required": ["pick"],
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        CommandSpec::without_params(
            CURRENT,
            "Show the current colour in the listed formats.",
            Effect::ReadOnly,
        ),
        CommandSpec::without_params(
            HISTORY,
            "List the picked colours, newest first.",
            Effect::ReadOnly,
        ),
        CommandSpec {
            name: CONVERT.into(),
            description: "Convert a colour to the listed formats (or one `format`). Changes nothing."
                .into(),
            params: json!({
                "type": "object",
                "properties": { "color": color_param("A colour in any format."), "format": format_param() },
                "required": ["color"],
                "x-positional": ["color"],
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        CommandSpec {
            name: CONTRAST.into(),
            description: "Check the contrast ratio of two colours (WCAG 2.x). Returns the ratio and the levels \
                          it passes."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "a": color_param("The first colour."),
                    "b": color_param("The second colour."),
                },
                "required": ["a", "b"],
                "x-positional": ["a", "b"],
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        CommandSpec::without_params(
            CLEAR,
            "Clear the colour history: remove every colour.",
            Effect::Destructive,
        )
        .logs(LogArgs::All),
        one_color(
            SET,
            "Set the current colour (the history is unchanged).",
            Effect::Idempotent,
        )
        .logs(LogArgs::All),
        one_color(
            REMOVE,
            "Remove one colour from the colour history.",
            Effect::Destructive,
        )
        .logs(LogArgs::All),
        CommandSpec {
            name: COPY.into(),
            description: "Copy the current colour, in the copy format or `format`.".into(),
            params: json!({
                "type": "object",
                "properties": { "format": format_param() },
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
    ]
}

fn color_arg(args: &Value, key: &str) -> Result<Rgb> {
    parse(args[key].as_str().unwrap_or_default()).map_err(|error| anyhow::anyhow!(error))
}

fn format_arg(args: &Value) -> Option<Format> {
    args["format"].as_str().and_then(Format::from_name)
}

/// What a caller sees while a pick runs: the command to ask again with.
fn pending(number: u64) -> Value {
    json!({
        "pick": number,
        "poll": { "command": PICK_STATUS, "args": { "pick": number } },
    })
}

impl Feature for ColorFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn needs(&self) -> Option<toolcrab_platform::Capability> {
        Some(toolcrab_platform::Capability::ColorPick)
    }

    /// Its own tests run it on any OS, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || toolcrab_platform::capabilities().offers(self.needs())
    }

    fn name(&self) -> &'static str {
        "Colour picker"
    }

    fn description(&self) -> &'static str {
        "Pick a colour from the screen, copy it in several formats and check its contrast."
    }

    fn start(&mut self) -> Result<()> {
        #[cfg(test)]
        if let Some((pasteboard, dir)) = &self.fake {
            self.shared
                .start(Store::new(dir.clone()), Box::new(pasteboard.clone()));
            return Ok(());
        }
        let dir = toolcrab_platform::app_dirs()?.data.join("color");
        self.shared
            .start(Store::new(dir), toolcrab_platform::system_pasteboard()?);
        Ok(())
    }

    fn stop(&mut self) {
        self.shared.stop();
    }

    fn commands(&self) -> Vec<CommandSpec> {
        specs()
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        if !self.shared.is_running() {
            bail!("the colour picker is not running");
        }
        let args = &command.args;
        let shared = &self.shared;
        match command.name.as_str() {
            PICK => {
                let number = shared.pick(self.picker.as_ref()).map_err(Logged::mark)?;
                Ok(pending(number))
            }
            PICK_STATUS => {
                let wanted = args["pick"].as_u64().unwrap_or_default();
                match shared.pick_state() {
                    PickState::Picking(number) if number == wanted => Ok(pending(number)),
                    PickState::Done(number, Some(color)) if number == wanted => {
                        Ok(shared.describe(color))
                    }
                    PickState::Done(number, None) if number == wanted => {
                        Ok(json!({ "cancelled": true }))
                    }
                    PickState::Failed(number, failure) if number == wanted => {
                        bail!("pick {number} failed: {}", failure.detail)
                    }
                    _ => bail!("pick {wanted} is over or unknown"),
                }
            }
            CURRENT => match shared.current() {
                Some(color) => Ok(shared.describe(color)),
                None => bail!("there is no current colour yet; pick or set one"),
            },
            HISTORY => {
                let describe = |color: Rgb| shared.describe(color)["hex"].clone();
                Ok(Value::Array(
                    shared.history().into_iter().map(describe).collect(),
                ))
            }
            CONVERT => {
                let color = color_arg(args, "color")?;
                let described = shared.describe(color);
                match format_arg(args) {
                    Some(format) => {
                        let text = service::format::print(color, format, shared.settings().style());
                        Ok(json!({ format.name(): text }))
                    }
                    None => Ok(described["formats"].clone()),
                }
            }
            CONTRAST => {
                let (a, b) = (color_arg(args, "a")?, color_arg(args, "b")?);
                let ratio = contrast(a, b);
                let passes = levels(ratio);
                Ok(json!({
                    "ratio": (ratio * 100.0).round() / 100.0,
                    "aa_normal": passes.aa_normal,
                    "aa_large": passes.aa_large,
                    "aaa_normal": passes.aaa_normal,
                    "aaa_large": passes.aaa_large,
                }))
            }
            CLEAR => Ok(json!({ "removed": shared.clear() })),
            SET => {
                let color = color_arg(args, "color")?;
                shared.set_current(color);
                Ok(shared.describe(color))
            }
            REMOVE => {
                let color = color_arg(args, "color")?;
                Ok(json!({ "removed": shared.remove(color) }))
            }
            COPY => {
                let Some(color) = shared.current() else {
                    bail!("there is no current colour yet; pick or set one");
                };
                Ok(json!({ "copied": shared.copy(color, format_arg(args))? }))
            }
            other => bail!("unknown command `{other}`"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use service::tests::{BrokenPicker, FakePasteboard, FakePicker, failure};
    use toolcrab_core::testing::{TempDir, capture_logs, logged_here};
    use toolcrab_core::{ErrorCode, Registry};

    fn registry(dir: &TempDir) -> (Registry, FakePasteboard, FakePicker, ColorHandle) {
        let pasteboard = FakePasteboard::default();
        let picker = FakePicker::default();
        let feature = ColorFeature {
            picker: Box::new(picker.clone()),
            fake: Some((pasteboard.clone(), dir.path().to_path_buf())),
            ..ColorFeature::default()
        };
        let handle = feature.color_handle();
        let mut registry = Registry::default();
        registry.register(Box::new(feature));
        assert!(registry.sync(&|_| true).is_empty());
        (registry, pasteboard, picker, handle)
    }

    fn run(
        registry: &mut Registry,
        name: &str,
        args: Value,
    ) -> Result<Value, toolcrab_core::CommandError> {
        registry.dispatch(Command::new(name, args))
    }

    #[test]
    fn pick_then_poll_until_the_colour_a_cancel_or_a_failure() {
        let dir = TempDir::new("color-feature-pick");
        let (mut registry, pasteboard, picker, _) = registry(&dir);
        let started = run(&mut registry, PICK, json!({})).unwrap();
        assert_eq!(started["poll"]["command"], PICK_STATUS);
        let args = started["poll"]["args"].clone();
        assert_eq!(
            run(&mut registry, PICK_STATUS, args.clone()).unwrap(),
            started,
            "still picking"
        );
        picker.finish(Some(Rgb::new(255, 0, 0)));
        let done = run(&mut registry, PICK_STATUS, args.clone()).unwrap();
        assert_eq!(done["hex"], "#ff0000");
        assert_eq!(done["formats"]["rgb"], "rgb(255 0 0)");
        assert_eq!(*pasteboard.0.lock().unwrap(), ["#ff0000"]);
        let again = run(&mut registry, PICK, json!({})).unwrap();
        picker.finish(None);
        let cancelled = run(&mut registry, PICK_STATUS, again["poll"]["args"].clone()).unwrap();
        assert_eq!(cancelled, json!({ "cancelled": true }));
        let failing = run(&mut registry, PICK, json!({})).unwrap();
        picker.end(Err(failure(None, "the portal denied it")));
        let failed = run(&mut registry, PICK_STATUS, failing["poll"]["args"].clone()).unwrap_err();
        assert_eq!(
            failed.to_string(),
            format!("pick {} failed: the portal denied it", failing["pick"])
        );
        assert_eq!(*pasteboard.0.lock().unwrap(), ["#ff0000"], "nothing copied");
        assert!(
            run(&mut registry, PICK_STATUS, args).is_err(),
            "an older pick is over"
        );
        assert!(
            run(&mut registry, PICK_STATUS, json!({ "pick": 0 })).is_err(),
            "below the minimum"
        );
    }

    #[test]
    fn a_pick_that_cannot_start_is_logged_once_and_says_so() {
        let dir = TempDir::new("color-feature-no-start");
        let (pasteboard, dir_path) = (FakePasteboard::default(), dir.path().to_path_buf());
        let mut registry = Registry::default();
        registry.register(Box::new(ColorFeature {
            picker: Box::new(BrokenPicker(|| {
                let error = std::io::Error::other("os error 35");
                anyhow::Error::from(error).context("no thread")
            })),
            fake: Some((pasteboard, dir_path)),
            ..ColorFeature::default()
        }));
        assert!(registry.sync(&|_| true).is_empty());
        capture_logs();
        let before = logged_here().len();
        let refused = run(&mut registry, PICK, json!({})).unwrap_err();
        assert_eq!(
            logged_here()[before..],
            ["the colour pick did not start: no thread: os error 35"]
        );
        assert_eq!(refused.message, "no thread: os error 35");
        assert_eq!(refused.code, ErrorCode::Internal);
        assert!(refused.is_logged(), "the app's buttons add no line");

        let nothing = run(&mut registry, COPY, json!({})).unwrap_err();
        assert!(!nothing.is_logged(), "nobody has logged this one");
        assert_eq!(logged_here().len(), before + 1);
    }

    #[test]
    fn current_set_copy_history_remove_and_clear() {
        let dir = TempDir::new("color-feature-commands");
        let (mut registry, pasteboard, picker, _) = registry(&dir);
        assert!(
            run(&mut registry, CURRENT, json!({})).is_err(),
            "nothing yet"
        );
        assert!(run(&mut registry, COPY, json!({})).is_err());
        let set = run(&mut registry, SET, json!({ "color": "hsl(0 100% 50%)" })).unwrap();
        assert_eq!(set["hex"], "#ff0000");
        assert_eq!(run(&mut registry, CURRENT, json!({})).unwrap(), set);
        assert_eq!(
            run(&mut registry, HISTORY, json!({})).unwrap(),
            json!([]),
            "set does not add"
        );
        assert_eq!(
            run(&mut registry, COPY, json!({ "format": "tuple" })).unwrap(),
            json!({ "copied": "255, 0, 0" })
        );
        assert_eq!(*pasteboard.0.lock().unwrap(), ["255, 0, 0"]);
        for color in ["#000000", "#ffffff", "#000000"] {
            run(&mut registry, PICK, json!({})).unwrap();
            picker.finish(Some(parse(color).unwrap()));
        }
        assert_eq!(
            run(&mut registry, HISTORY, json!({})).unwrap(),
            json!(["#000000", "#ffffff"])
        );
        assert_eq!(
            run(&mut registry, REMOVE, json!({ "color": "#fff" })).unwrap(),
            json!({ "removed": true })
        );
        assert_eq!(
            run(&mut registry, REMOVE, json!({ "color": "#fff" })).unwrap(),
            json!({ "removed": false })
        );
        assert_eq!(
            run(&mut registry, CLEAR, json!({})).unwrap(),
            json!({ "removed": 1 })
        );
        let before = run(&mut registry, CURRENT, json!({})).unwrap();
        assert_eq!(before["hex"], "#000000", "the last pick is current");
        let error = run(&mut registry, SET, json!({ "color": "not a colour" })).unwrap_err();
        assert_eq!(error.code, ErrorCode::Failed);
        assert_eq!(
            run(&mut registry, CURRENT, json!({})).unwrap(),
            before,
            "an invalid colour changes nothing"
        );
    }

    #[test]
    fn convert_and_contrast_change_nothing() {
        let dir = TempDir::new("color-feature-convert");
        let (mut registry, pasteboard, _, handle) = registry(&dir);
        assert_eq!(
            run(&mut registry, CONVERT, json!({ "color": "#1e90ff" })).unwrap(),
            json!({ "hex": "#1e90ff", "rgb": "rgb(30 144 255)", "hsl": "hsl(209.6 100% 55.9%)" })
        );
        assert_eq!(
            run(
                &mut registry,
                CONVERT,
                json!({ "color": "#1e90ff", "format": "hwb" })
            )
            .unwrap(),
            json!({ "hwb": "hwb(209.6 11.8% 0%)" })
        );
        assert!(
            run(
                &mut registry,
                CONVERT,
                json!({ "color": "#1e90ff", "format": "lab" })
            )
            .is_err()
        );
        let contrast = run(
            &mut registry,
            CONTRAST,
            json!({ "a": "#000", "b": "white" }),
        );
        assert!(contrast.is_err(), "names are not read");
        let contrast = run(&mut registry, CONTRAST, json!({ "a": "#000", "b": "#fff" })).unwrap();
        assert_eq!(
            contrast,
            json!({ "ratio": 21.0, "aa_normal": true, "aa_large": true, "aaa_normal": true, "aaa_large": true })
        );
        let grey = run(&mut registry, CONTRAST, json!({ "a": "#777", "b": "#fff" })).unwrap();
        assert_eq!(grey["ratio"], 4.48);
        assert_eq!(
            (grey["aa_normal"].as_bool(), grey["aa_large"].as_bool()),
            (Some(false), Some(true))
        );
        assert!(handle.shared().current().is_none());
        assert!(pasteboard.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_stopped_feature_answers_nothing() {
        let dir = TempDir::new("color-feature-stopped");
        let (mut registry, _, _, _) = registry(&dir);
        registry.sync(&|_| false);
        assert_eq!(
            run(&mut registry, CURRENT, json!({})).unwrap_err().code,
            ErrorCode::FeatureNotRunning
        );
    }
}
