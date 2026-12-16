//! The pill's keys in `[selection]`, next to the clipboard's: `buttons` (the pill on, by
//! default) and `button_size`.

use gpui::App;
use serde_json::json;
use toolcrab_clipboard::SELECTION;
use toolcrab_core::Settings;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_ui::key;

use super::view::{COMPACT, LARGE, Metrics};

/// `[selection] button_size`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ButtonSize {
    #[default]
    Compact,
    Large,
}

impl ButtonSize {
    pub const ALL: [ButtonSize; 2] = [ButtonSize::Compact, ButtonSize::Large];

    /// Its word in the config.
    pub fn as_config(self) -> &'static str {
        match self {
            ButtonSize::Compact => "compact",
            ButtonSize::Large => "large",
        }
    }

    /// The locale key of its name in Settings.
    pub fn label_key(self) -> &'static str {
        match self {
            ButtonSize::Compact => key!("settings.selection.compact"),
            ButtonSize::Large => key!("settings.selection.large"),
        }
    }

    pub fn metrics(self) -> &'static Metrics {
        match self {
            ButtonSize::Compact => &COMPACT,
            ButtonSize::Large => &LARGE,
        }
    }
}

/// The pill's keys of `[selection]`; a missing or bad one takes its default.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct PillSettings {
    /// The pill shows at a selection. Default on.
    pub buttons: bool,
    pub button_size: ButtonSize,
}

impl Default for PillSettings {
    fn default() -> Self {
        Self {
            buttons: true,
            button_size: ButtonSize::default(),
        }
    }
}

/// The pill's settings now.
pub fn read(cx: &App) -> PillSettings {
    crate::settings::section(cx, SELECTION)
}

/// The pill's settings in `settings`, for a Settings page drawn from them.
pub fn read_from(settings: &Settings) -> PillSettings {
    toolcrab_ui::host::read_section(settings, SELECTION).0
}

/// `[selection] buttons` and `button_size` for the settings registry, on the Selection page.
pub fn settings() -> Vec<SettingSpec> {
    let defaults = PillSettings::default();
    vec![
        SettingSpec::new(
            SELECTION,
            "buttons",
            "Buttons at the selection",
            Kind::Bool,
            json!(defaults.buttons),
            toolcrab_ui::i18n::english(
                "Shows buttons next to the text you select in any app: Read aloud, Translate, \
                 Summarize, Copy and Paste. Translate and Summarize need the text model \
                 (Settings → Text model). In Chromium browsers (Chrome, Edge, Brave…) Toolcrab \
                 turns on the browser's accessibility mode while it reads selections; \
                 window-arranging tools may move those windows less smoothly.",
                "Shows buttons next to the text you select in any app: Read aloud, Translate, \
                 Summarize, Copy and Paste. Translate and Summarize need the text model \
                 (Settings → Text model).",
            ),
        )
        .page("Selection")
        .privacy(),
        SettingSpec::new(
            SELECTION,
            "button_size",
            "Button size",
            Kind::Enum(ButtonSize::ALL.map(ButtonSize::as_config).to_vec()),
            json!(defaults.button_size.as_config()),
            "The size of the buttons at the selection: compact or large.",
        )
        .page("Selection"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_keys_read_as_on_and_compact_and_a_bad_one_as_its_default() {
        assert_eq!(read_from(&Settings::default()), PillSettings::default());
        assert!(PillSettings::default().buttons);
        assert_eq!(PillSettings::default().button_size, ButtonSize::Compact);
        let mut settings = Settings::default();
        settings.set_key(SELECTION, "buttons", false);
        settings.set_key(SELECTION, "button_size", "huge");
        assert_eq!(
            read_from(&settings),
            PillSettings {
                buttons: false,
                button_size: ButtonSize::Compact,
            }
        );
        settings.set_key(SELECTION, "button_size", "large");
        assert_eq!(read_from(&settings).button_size, ButtonSize::Large);
    }
}
