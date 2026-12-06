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

/// `[general] hide_from_capture`. A missing key is `Clipboard`, except after a config file that
/// failed to load (`loaded` false) until the key is set again; that, and a value this version
/// cannot read (an unknown word, not text, `[general]` not a table), is `Always`.
pub fn mode_of(settings: &Settings, loaded: bool) -> CaptureMode {
    let Some(section) = settings.other.get(SECTION) else {
        return unset(loaded);
    };
    let Some(section) = section.as_table() else {
        return CaptureMode::Always;
    };
    match section.get(KEY) {
        None => unset(loaded),
        Some(value) => value
            .as_str()
            .and_then(CaptureMode::parse)
            .unwrap_or(CaptureMode::Always),
    }
}

/// The mode with no key: the default, or `Always` when the file that may hold the user's choice
/// could not be read.
fn unset(loaded: bool) -> CaptureMode {
    if loaded {
        CaptureMode::default()
    } else {
        CaptureMode::Always
    }
}

/// Writes into `raw` the mode `mode_of(raw, false)` gives without the key when `raw` lacks it,
/// so a file saved from `raw` keeps that mode once it loads.
pub fn fill_unchosen(raw: &mut Settings) {
    raw.set_key_if_missing(SECTION, KEY, CaptureMode::Always.as_config());
}
