//! The `[color]` section of the config and what it means. Pure.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use serde_json::json;
use toolcrab_core::setting::{Kind, SettingSpec};

use super::format::{Format, Style};

/// Shown when the config names no known format.
pub const DEFAULT_FORMATS: [Format; 3] = [Format::Hex, Format::Rgb, Format::Hsl];
pub const DEFAULT_HISTORY_LIMIT: i64 = 50;
pub const MIN_HISTORY_LIMIT: i64 = 1;
pub const MAX_HISTORY_LIMIT: i64 = 500;
/// The limits the settings page offers.
pub const HISTORY_LIMIT_CHOICES: [i64; 5] = [10, 25, 50, 100, 500];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ColorSettings {
    /// The formats the section lists, by name (see `Format::name`); `None`: the default.
    pub formats: Option<Vec<String>>,
    /// The format a pick copies.
    pub copy_format: String,
    pub uppercase_hex: bool,
    pub legacy_commas: bool,
    /// Colours kept in the history, 1–500. A value that is not an integer reads as 500, so it
    /// drops no colour.
    #[serde(deserialize_with = "limit_or_most")]
    pub history_limit: i64,
}

/// A non-integer `history_limit` is logged once per run.
static WRONG_LIMIT_LOGGED: AtomicBool = AtomicBool::new(false);

fn limit_or_most<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    Ok(
        match <serde_json::Value as Deserialize>::deserialize(deserializer)?.as_i64() {
            Some(limit) => limit,
            None => {
                if !WRONG_LIMIT_LOGGED.swap(true, Ordering::Relaxed) {
                    log::warn!(
                        "invalid `history_limit` in the [color] section; no colour is dropped"
                    );
                }
                MAX_HISTORY_LIMIT
            }
        },
    )
}

impl Default for ColorSettings {
    fn default() -> Self {
        Self {
            formats: None,
            copy_format: Format::Hex.name().into(),
            uppercase_hex: false,
            legacy_commas: false,
            history_limit: DEFAULT_HISTORY_LIMIT,
        }
    }
}

/// The `[color]` settings for the settings registry.
pub fn specs() -> Vec<SettingSpec> {
    let defaults = ColorSettings::default();
    let names: Vec<&'static str> = Format::ALL.map(Format::name).to_vec();
    let spec = |key, label, kind, default, description| {
        SettingSpec::new("color", key, label, kind, default, description).page("Colour")
    };
    vec![
        spec(
            "formats",
            "Formats in the list",
            Kind::List {
                members: Some(names.clone()),
            },
            json!(DEFAULT_FORMATS.map(Format::name)),
            "The formats the colour section lists, in order; empty: the default ones.",
        ),
        spec(
            "copy_format",
            "Copy after a pick",
            Kind::Enum(names),
            json!(defaults.copy_format),
            "The format a picked colour is copied in.",
        ),
        spec(
            "uppercase_hex",
            "Upper-case HEX",
            Kind::Bool,
            json!(defaults.uppercase_hex),
            "#1E90FF instead of #1e90ff.",
        ),
        spec(
            "legacy_commas",
            "Comma syntax",
            Kind::Bool,
            json!(defaults.legacy_commas),
            "rgb(30, 144, 255) instead of rgb(30 144 255); also RGBA and HSL.",
        ),
        spec(
            "history_limit",
            "History keeps",
            Kind::Integer {
                min: MIN_HISTORY_LIMIT,
                max: MAX_HISTORY_LIMIT,
            },
            json!(defaults.history_limit),
            "Colours the history keeps; older ones are dropped.",
        ),
    ]
}

impl ColorSettings {
    /// The listed formats in the configured order, each once. Unknown names are skipped; when
    /// none is left (also for an empty list), the default ones.
    pub fn formats(&self) -> Vec<Format> {
        let mut formats: Vec<Format> = Vec::new();
        for name in self.formats.iter().flatten() {
            if let Some(format) = Format::from_name(name)
                && !formats.contains(&format)
            {
                formats.push(format);
            }
        }
        if formats.is_empty() {
            DEFAULT_FORMATS.to_vec()
        } else {
            formats
        }
    }

    /// The format a pick copies: the configured one (also when it is not listed), HEX when the
    /// name is unknown.
    pub fn copy_format(&self) -> Format {
        Format::from_name(&self.copy_format).unwrap_or(Format::Hex)
    }

    pub fn style(&self) -> Style {
        Style {
            uppercase_hex: self.uppercase_hex,
            legacy_commas: self.legacy_commas,
        }
    }

    /// After a config file that failed to load (`loaded` false), `history_limit` is the
    /// largest unless `raw` holds one the user set since: a default they never chose drops no
    /// colour.
    pub fn keep_unless_chosen(mut self, loaded: bool, raw: &toolcrab_core::Settings) -> Self {
        let chosen = raw
            .other
            .get(crate::ID)
            .is_some_and(|section| section.get("history_limit").is_some());
        if !loaded && !chosen {
            self.history_limit = MAX_HISTORY_LIMIT;
        }
        self
    }

    /// Writes into `raw` the `history_limit` that `keep_unless_chosen(false, raw)` applies when
    /// `raw` lacks it, so a file saved from `raw` keeps applying it once it loads.
    pub fn fill_unchosen(raw: &mut toolcrab_core::Settings) {
        raw.set_key_if_missing(crate::ID, "history_limit", MAX_HISTORY_LIMIT);
    }

    pub fn history_limit(&self) -> usize {
        self.history_limit
            .clamp(MIN_HISTORY_LIMIT, MAX_HISTORY_LIMIT) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_formats(names: &[&str]) -> ColorSettings {
        ColorSettings {
            formats: Some(names.iter().map(|name| name.to_string()).collect()),
            ..ColorSettings::default()
        }
    }

    #[test]
    fn defaults() {
        let settings = ColorSettings::default();
        assert_eq!(settings.formats(), DEFAULT_FORMATS);
        assert_eq!(settings.copy_format(), Format::Hex);
        assert_eq!(settings.history_limit(), 50);
        assert_eq!(settings.style(), Style::default());
    }

    #[test]
    fn unknown_formats_are_skipped_and_nothing_left_means_the_default() {
        assert_eq!(
            with_formats(&["oklch", "lab", "hex", "OKLCH"]).formats(),
            [Format::Oklch, Format::Hex],
            "order kept, unknown and repeated skipped"
        );
        assert_eq!(with_formats(&[]).formats(), DEFAULT_FORMATS, "empty");
        assert_eq!(with_formats(&["lab", "cmyk"]).formats(), DEFAULT_FORMATS);
    }

    #[test]
    fn the_copy_format_may_be_unlisted_and_unknown_means_hex() {
        let settings = ColorSettings {
            copy_format: "oklch".into(),
            ..with_formats(&["hex"])
        };
        assert_eq!(settings.copy_format(), Format::Oklch);
        let unknown = ColorSettings {
            copy_format: "lab".into(),
            ..ColorSettings::default()
        };
        assert_eq!(unknown.copy_format(), Format::Hex);
    }

    #[test]
    fn the_history_limit_is_clamped() {
        let limit = |value: i64| {
            ColorSettings {
                history_limit: value,
                ..ColorSettings::default()
            }
            .history_limit()
        };
        assert_eq!(limit(0), 1);
        assert_eq!(limit(1), 1);
        assert_eq!(limit(-7), 1);
        assert_eq!(limit(500), 500);
        assert_eq!(limit(501), 500);
        assert_eq!(limit(i64::MAX), 500);
        for choice in HISTORY_LIMIT_CHOICES {
            assert_eq!(limit(choice) as i64, choice);
        }
    }

    /// `[color]` as the app reads it from a config file holding `toml`.
    fn read(toml: &str) -> ColorSettings {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = toolcrab_core::testing::TempDir::new(&format!(
            "color-config-{}",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.join("config.toml");
        std::fs::write(&path, toml).unwrap();
        let raw = toolcrab_core::Settings::load(&path).unwrap();
        let (settings, problems) = raw.section_by_key::<ColorSettings>(crate::ID);
        assert!(problems.is_empty(), "{problems:?}");
        settings
    }

    #[test]
    fn a_limit_that_is_not_an_integer_drops_no_colour_and_a_missing_one_is_fifty() {
        assert_eq!(read("").history_limit(), 50, "no section");
        assert_eq!(read("[color]\nuppercase_hex = true\n").history_limit(), 50);
        assert_eq!(read("[color]\nhistory_limit = 10\n").history_limit(), 10);
        assert_eq!(
            read("[color]\nhistory_limit = 0\n").history_limit(),
            1,
            "clamped"
        );
        for value in ["\"100\"", "1.5", "true", "[10]", "{ n = 10 }"] {
            let settings = read(&format!(
                "[color]\nuppercase_hex = true\nhistory_limit = {value}\n"
            ));
            assert_eq!(settings.history_limit(), 500, "{value}");
            assert!(settings.uppercase_hex, "{value}: the other keys still read");
        }
    }

    #[test]
    fn after_a_config_that_failed_to_load_only_a_chosen_limit_drops_colours() {
        let fallback = toolcrab_core::Settings::default();
        let limit = |settings: ColorSettings, loaded, raw: &toolcrab_core::Settings| {
            settings.keep_unless_chosen(loaded, raw).history_limit()
        };
        assert_eq!(limit(ColorSettings::default(), false, &fallback), 500);
        assert_eq!(
            limit(ColorSettings::default(), true, &fallback),
            50,
            "a file without the key"
        );
        let mut chosen = fallback.clone();
        chosen.set_key(crate::ID, "history_limit", 10);
        assert_eq!(
            limit(read("[color]\nhistory_limit = 10\n"), false, &chosen),
            10,
            "set by the user since"
        );
        let mut other = fallback.clone();
        other.set_key(crate::ID, "uppercase_hex", true);
        assert_eq!(
            limit(ColorSettings::default(), false, &other),
            500,
            "another [color] key set since"
        );
    }

    #[test]
    fn the_section_reads_from_the_config() {
        let mut settings = toolcrab_core::Settings::default();
        settings.set_key("color", "formats", vec!["hwb", "x"]);
        settings.set_key("color", "uppercase_hex", true);
        let read = settings.section::<ColorSettings>("color").unwrap();
        assert_eq!(read.formats(), [Format::Hwb]);
        assert!(read.uppercase_hex);
        assert!(!read.legacy_commas, "absent keys keep their default");
    }
}
