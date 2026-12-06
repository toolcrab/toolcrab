//! Hiding Toolcrab's windows from screenshots, recordings and screen sharing:
//! `[general] hide_from_capture`, app-wide. Each window works out whether it shows clipboard
//! content now and keeps its platform flag in step (`Flag`).

use gpui::{App, Window};
use serde_json::json;
use toolcrab_core::setting::{Kind, SettingSpec};

use crate::settings;

pub(crate) use toolcrab_ui::capture::{KEY, SECTION};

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

pub use toolcrab_ui::capture::{CaptureMode, mode_of};

pub fn mode(cx: &App) -> CaptureMode {
    mode_of(settings::get(cx), settings::loaded_at_start(cx))
}

/// Whether the shown section (`None`: none) shows clipboard content (its feature declares so).
pub fn shows_clipboard(section: Option<&str>) -> bool {
    section.is_some_and(|id| {
        crate::features::uis()
            .get(id)
            .and_then(|ui| ui.section())
            .is_some_and(|section| section.shows_clipboard)
    })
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
    fn a_missing_value_is_clipboard_and_one_that_cannot_be_read_hides_always() {
        let mut settings = toolcrab_core::Settings::default();
        let mode = |settings: &toolcrab_core::Settings| mode_of(settings, true);
        assert_eq!(mode(&settings), CaptureMode::Clipboard, "no [general]");
        settings.set_key(SECTION, "tab_order", vec!["audio".to_string()]);
        assert_eq!(mode(&settings), CaptureMode::Clipboard, "no key");
        for mode_set in CaptureMode::ALL {
            settings.set_key(SECTION, KEY, mode_set.as_config());
            assert_eq!(mode(&settings), mode_set);
        }
        for word in ["sometimes", "", "Never", " never", "clipboard "] {
            settings.set_key(SECTION, KEY, word);
            assert_eq!(
                mode(&settings),
                CaptureMode::Always,
                "unknown word {word:?}"
            );
        }
        settings.set_key(SECTION, KEY, false);
        assert_eq!(mode(&settings), CaptureMode::Always, "not text");
        settings.set_key(SECTION, KEY, 0_i64);
        assert_eq!(mode(&settings), CaptureMode::Always, "a number");
        let mut not_a_table = toolcrab_core::Settings::default();
        not_a_table.other.insert(SECTION.into(), 1_i64.into());
        assert_eq!(mode(&not_a_table), CaptureMode::Always, "[general] broken");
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
    fn after_a_config_that_failed_to_load_windows_hide_until_the_user_sets_it() {
        let fallback = toolcrab_core::Settings::default();
        assert_eq!(mode_of(&fallback, false), CaptureMode::Always, "defaults");
        let mut other = fallback.clone();
        other.set_key(SECTION, "tab_order", vec!["audio".to_string()]);
        assert_eq!(
            mode_of(&other, false),
            CaptureMode::Always,
            "another [general] key set since"
        );
        for mode in CaptureMode::ALL {
            let mut chosen = fallback.clone();
            chosen.set_key(SECTION, KEY, mode.as_config());
            assert_eq!(mode_of(&chosen, false), mode, "set since: {mode:?}");
        }
        let mut not_a_table = fallback.clone();
        not_a_table.other.insert(SECTION.into(), 1_i64.into());
        assert_eq!(mode_of(&not_a_table, false), CaptureMode::Always);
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
