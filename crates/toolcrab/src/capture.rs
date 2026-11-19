//! Hiding Toolcrab's windows from screenshots, recordings and screen sharing:
//! `[general] hide_from_capture`, app-wide. Each window works out whether it shows clipboard
//! content now and keeps its platform flag in step (`Flag`).

use gpui::{App, Window};
use serde_json::json;
use toolcrab_core::Settings;
use toolcrab_core::setting::{Kind, SettingSpec};

use crate::popover::CLIPBOARD_SECTION;
use crate::settings;

pub(crate) const SECTION: &str = "general";
pub(crate) const KEY: &str = "hide_from_capture";

/// `[general] hide_from_capture` for the settings registry; every window applies it when drawn.
pub fn setting() -> SettingSpec {
    SettingSpec::new(
        SECTION,
        KEY,
        "Hide from screen capture",
        Kind::Enum(CaptureMode::ALL.map(CaptureMode::as_config).to_vec()),
        json!(CaptureMode::default().as_config()),
        "Keep Toolcrab's windows out of screenshots, recordings and screen sharing: clipboard \
         (while they show clipboard history), always or never.",
    )
    .page("Clipboard")
    .privacy()
}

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
            Self::Clipboard => toolcrab_ui::t!("capture.mode.clipboard"),
            Self::Always => toolcrab_ui::t!("capture.mode.always"),
            Self::Never => toolcrab_ui::t!("capture.mode.never"),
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

pub fn mode(cx: &App) -> CaptureMode {
    mode_of(settings::get(cx))
}

/// Saves `[general] hide_from_capture` and redraws every window, which applies it.
pub fn set_mode(mode: CaptureMode, cx: &mut App) {
    settings::update(cx, |settings| {
        settings.set_key(SECTION, KEY, mode.as_config())
    });
    cx.refresh_windows();
}

/// Whether the shown section (`None`: none) is the clipboard history.
pub fn shows_clipboard(section: Option<&str>) -> bool {
    section == Some(CLIPBOARD_SECTION)
}

/// The capture flag last given to one window; the platform is called only on a change.
#[derive(Debug, Default)]
pub struct Flag(Option<bool>);

impl Flag {
    /// Hides `window` from capture when `mode` says so for `clipboard_visible`. Main thread
    /// only; call it from the window's render, which runs before each frame.
    pub fn apply(&mut self, mode: CaptureMode, clipboard_visible: bool, window: &Window) {
        let hidden = mode.hides(clipboard_visible);
        if self.changes_to(hidden)
            && let Err(error) = toolcrab_platform::set_window_capture_hidden(window, hidden)
        {
            eprintln!("toolcrab: {error:#}");
        }
    }

    /// Records `hidden`; true when it differs from the last value (or there was none).
    fn changes_to(&mut self, hidden: bool) -> bool {
        let changed = self.0 != Some(hidden);
        self.0 = Some(hidden);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_decides_for_both_visibilities() {
        let cases = [
            (CaptureMode::Clipboard, false, false),
            (CaptureMode::Clipboard, true, true),
            (CaptureMode::Always, false, true),
            (CaptureMode::Always, true, true),
            (CaptureMode::Never, false, false),
            (CaptureMode::Never, true, false),
        ];
        for (mode, visible, hidden) in cases {
            assert_eq!(mode.hides(visible), hidden, "{mode:?}, visible {visible}");
        }
    }

    #[test]
    fn every_mode_round_trips_and_the_default_is_clipboard() {
        for mode in CaptureMode::ALL {
            assert_eq!(CaptureMode::parse(mode.as_config()), Some(mode));
        }
        assert_eq!(CaptureMode::default(), CaptureMode::Clipboard);
        for word in ["", "Always", " never", "none", "clipboard "] {
            assert_eq!(CaptureMode::parse(word), None, "{word:?}");
        }
    }

    #[test]
    fn every_mode_has_its_own_english_label() {
        let labels = CaptureMode::ALL.map(CaptureMode::label);
        assert_eq!(labels, ["While clipboard history shows", "Always", "Never"]);
    }

    #[test]
    fn the_config_value_falls_back_to_clipboard() {
        let mut settings = Settings::default();
        assert_eq!(mode_of(&settings), CaptureMode::Clipboard, "no [general]");
        settings.set_key(SECTION, "tab_order", vec!["audio".to_string()]);
        assert_eq!(mode_of(&settings), CaptureMode::Clipboard, "no key");
        for mode in CaptureMode::ALL {
            settings.set_key(SECTION, KEY, mode.as_config());
            assert_eq!(mode_of(&settings), mode);
        }
        settings.set_key(SECTION, KEY, "sometimes");
        assert_eq!(mode_of(&settings), CaptureMode::Clipboard, "unknown word");
        settings.set_key(SECTION, KEY, true);
        assert_eq!(mode_of(&settings), CaptureMode::Clipboard, "not text");
        let mut not_a_table = Settings::default();
        not_a_table.other.insert(SECTION.into(), 1_i64.into());
        assert_eq!(
            mode_of(&not_a_table),
            CaptureMode::Clipboard,
            "[general] broken"
        );
        settings.set_key(SECTION, KEY, "never");
        assert_eq!(
            settings.other[SECTION]["tab_order"]
                .as_array()
                .map(Vec::len),
            Some(1),
            "the section's other keys stay"
        );
    }

    #[test]
    fn only_the_clipboard_section_counts_as_clipboard_content() {
        assert!(shows_clipboard(Some("clipboard")));
        for section in [
            None,
            Some("audio"),
            Some("home"),
            Some(""),
            Some("Clipboard"),
        ] {
            assert!(!shows_clipboard(section), "{section:?}");
        }
    }

    #[test]
    fn the_flag_reports_only_changes() {
        let mut flag = Flag::default();
        assert!(flag.changes_to(false), "the first value is always given");
        assert!(!flag.changes_to(false));
        assert!(flag.changes_to(true));
        assert!(!flag.changes_to(true));
        assert!(flag.changes_to(false));
        let mut hidden_first = Flag::default();
        assert!(hidden_first.changes_to(true));
    }
}
