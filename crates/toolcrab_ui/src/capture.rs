//! When Toolcrab's windows hide from screenshots, recordings and screen sharing:
//! `[general] hide_from_capture`, app-wide.

use toolcrab_core::Settings;

/// The section and key of the mode.
pub const SECTION: &str = "general";
pub const KEY: &str = "hide_from_capture";

/// When a window is hidden from screen capture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CaptureMode {
    /// While the window shows clipboard history.
    #[default]
    Clipboard,
    Always,
    Never,
}

impl CaptureMode {
    pub const ALL: [Self; 3] = [Self::Clipboard, Self::Always, Self::Never];

    /// The mode for a config word; `None` for a word this version does not know.
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_config() == word)
    }

    pub fn as_config(self) -> &'static str {
        match self {
            Self::Clipboard => "clipboard",
            Self::Always => "always",
            Self::Never => "never",
        }
    }

    /// The label in Settings, in the user's language.
    pub fn label(self) -> String {
        match self {
            Self::Clipboard => crate::t!("capture.mode.clipboard"),
            Self::Always => crate::t!("capture.mode.always"),
            Self::Never => crate::t!("capture.mode.never"),
        }
    }

    /// Whether a window that shows clipboard content (`clipboard_visible`) is hidden.
    pub fn hides(self, clipboard_visible: bool) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Clipboard => clipboard_visible,
        }
    }
}

/// `[general] hide_from_capture`; a missing, unknown or non-text value is `Clipboard`.
pub fn mode_of(settings: &Settings) -> CaptureMode {
    settings
        .other
        .get(SECTION)
        .and_then(|section| section.get(KEY))
        .and_then(|value| value.as_str())
        .and_then(CaptureMode::parse)
        .unwrap_or_default()
}
