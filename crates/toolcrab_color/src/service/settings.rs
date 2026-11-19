//! The `[color]` section of the config and what it means. Pure.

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
    /// Colours kept in the history, 1–500.
    pub history_limit: i64,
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
