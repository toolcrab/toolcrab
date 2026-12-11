//! When Toolcrab's windows hide from screenshots, recordings and screen sharing:
//! `[general] hide_from_capture`, app-wide.

use gpui::Window;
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

/// The capture flag one window has; the platform is called only on a change, and again on the
/// next draw after a call that failed.
#[derive(Debug, Default)]
pub struct Flag {
    /// The value the platform took.
    applied: Option<bool>,
    /// The value whose call failed last, so a failure that repeats is logged once.
    failed: Option<bool>,
}

impl Flag {
    /// Hides `window` from capture when `mode` says so for `clipboard_visible`. Main thread
    /// only; call it from the window's render, which runs before each frame.
    /// Does nothing where the OS cannot hide windows (the Settings row says so).
    pub fn apply(&mut self, mode: CaptureMode, clipboard_visible: bool, window: &Window) {
        if !toolcrab_platform::capabilities().capture_hiding.usable() {
            return;
        }
        self.sync(mode.hides(clipboard_visible), |hidden| {
            toolcrab_platform::set_window_capture_hidden(window, hidden)
        });
    }

    /// Gives `hidden` to `set` unless the platform already took it; it counts as taken only
    /// when `set` returned Ok.
    fn sync(&mut self, hidden: bool, set: impl FnOnce(bool) -> anyhow::Result<()>) {
        if self.applied == Some(hidden) {
            return;
        }
        match set(hidden) {
            Ok(()) => {
                self.applied = Some(hidden);
                self.failed = None;
            }
            Err(error) => {
                if self.failed != Some(hidden) {
                    log::warn!("capture hiding: {error:#}");
                }
                self.failed = Some(hidden);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Syncs `hidden` with a platform call that returns `result`; the values the call got.
    fn sync(flag: &mut Flag, hidden: bool, result: anyhow::Result<()>) -> Vec<bool> {
        let mut calls = Vec::new();
        flag.sync(hidden, |value| {
            calls.push(value);
            result
        });
        calls
    }

    #[test]
    fn the_flag_calls_the_platform_only_on_changes() {
        let mut flag = Flag::default();
        assert_eq!(
            sync(&mut flag, false, Ok(())),
            [false],
            "the first value is given"
        );
        assert_eq!(sync(&mut flag, false, Ok(())), [] as [bool; 0]);
        assert_eq!(sync(&mut flag, true, Ok(())), [true]);
        assert_eq!(sync(&mut flag, true, Ok(())), [] as [bool; 0]);
        assert_eq!(sync(&mut flag, false, Ok(())), [false]);
        let mut hidden_first = Flag::default();
        assert_eq!(sync(&mut hidden_first, true, Ok(())), [true]);
    }

    #[test]
    fn a_failed_call_is_tried_again_until_it_works() {
        let mut flag = Flag::default();
        assert_eq!(sync(&mut flag, true, Err(anyhow::anyhow!("no"))), [true]);
        assert_eq!(sync(&mut flag, true, Err(anyhow::anyhow!("no"))), [true]);
        assert_eq!(flag.failed, Some(true), "a repeated failure is logged once");
        assert_eq!(sync(&mut flag, true, Ok(())), [true]);
        assert_eq!(sync(&mut flag, true, Ok(())), [] as [bool; 0]);
        assert_eq!(flag.failed, None);
    }

    #[test]
    fn a_failed_change_keeps_the_value_the_platform_has() {
        let mut flag = Flag::default();
        sync(&mut flag, false, Ok(()));
        assert_eq!(sync(&mut flag, true, Err(anyhow::anyhow!("no"))), [true]);
        assert_eq!(flag.applied, Some(false));
        // Back to what the window already has: nothing to call.
        assert_eq!(sync(&mut flag, false, Ok(())), [] as [bool; 0]);
        assert_eq!(sync(&mut flag, true, Ok(())), [true]);
        assert_eq!(flag.applied, Some(true));
    }
}
