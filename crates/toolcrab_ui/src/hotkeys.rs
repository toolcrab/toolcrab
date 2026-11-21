//! The global hotkeys as the Settings rows and the tray show them: why one from the settings
//! did not register (the log alone is not seen), and the app's registered set with its latest
//! status, which says the keys where the desktop assigns them. Keyed by the owner: `"open"`,
//! `"island"` or a feature id.

use std::collections::BTreeMap;

use gpui::prelude::*;
use gpui::{App, Div, Global, SharedString, div};
use gpui_component::button::Button;
use gpui_component::{Sizable, h_flex};
use toolcrab_platform::{HotkeyBinding, Hotkeys, HotkeysState, HotkeysStatus};

use crate::settings_page::{Control, Text};
use crate::t;

/// What went wrong with a hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyProblem {
    /// Another app (or the system) holds the combination.
    Taken,
    /// An earlier hotkey of Toolcrab's has the same combination.
    Duplicate,
}

impl HotkeyProblem {
    /// The key of the text that says it.
    pub fn text_key(self) -> &'static str {
        match self {
            HotkeyProblem::Taken => crate::key!("settings.hotkey_taken"),
            HotkeyProblem::Duplicate => crate::key!("settings.hotkey_duplicate"),
        }
    }
}

/// Per owner, the hotkey text that was tried and what went wrong with it.
#[derive(Default)]
struct Problems(BTreeMap<&'static str, (String, HotkeyProblem)>);

impl Global for Problems {}

impl Problems {
    fn set(&mut self, owner: &'static str, text: &str, problem: Option<HotkeyProblem>) {
        match problem {
            Some(problem) => self.0.insert(owner, (text.trim().to_string(), problem)),
            None => self.0.remove(owner),
        };
    }

    fn get(&self, owner: &str, text: &str) -> Option<HotkeyProblem> {
        let (tried, problem) = self.0.get(owner)?;
        (tried == text.trim()).then_some(*problem)
    }
}

/// Records the outcome of registering `owner`'s hotkey `text` (`None`: it registered or there
/// is none).
pub fn set_problem(cx: &mut App, owner: &'static str, text: &str, problem: Option<HotkeyProblem>) {
    cx.default_global::<Problems>().set(owner, text, problem);
}

/// What went wrong registering `owner`'s hotkey, when it was `text` (surrounding spaces aside):
/// a text changed since (applied after a restart) was never tried.
pub fn problem(cx: &App, owner: &str, text: &str) -> Option<HotkeyProblem> {
    cx.try_global::<Problems>()?.get(owner, text)
}

/// The app's hotkeys as registered, with the status they last reported.
struct Registered {
    hotkeys: Box<dyn Hotkeys>,
    status: HotkeysStatus,
}

impl Global for Registered {}

/// Keeps the app's registered `hotkeys` (for the rest of the run) with `status`, their status
/// now.
pub fn set_registered(cx: &mut App, hotkeys: Box<dyn Hotkeys>, status: HotkeysStatus) {
    cx.set_global(Registered { hotkeys, status });
}

/// Records the status the hotkeys reported last (`HotkeyEvent::Changed`).
pub fn set_status(cx: &mut App, status: HotkeysStatus) {
    if cx.has_global::<Registered>() {
        cx.global_mut::<Registered>().status = status;
    }
}

/// The hotkeys' latest status; `None` when none are registered.
pub fn status(cx: &App) -> Option<&HotkeysStatus> {
    cx.try_global::<Registered>()
        .map(|registered| &registered.status)
}

/// Asks the desktop for the keys again (its dialog shows once more).
pub fn ask_again(cx: &App) {
    if let Some(registered) = cx.try_global::<Registered>() {
        registered.hotkeys.ask_again();
    }
}

/// What a hotkey row shows where the desktop assigns the keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assigned {
    /// The key as the desktop words it; `None`: no key.
    pub key: Option<String>,
    /// The key of the text that says why no key works.
    pub problem: Option<&'static str>,
    /// The user dismissed the desktop's dialog: offer to ask again.
    pub ask: bool,
}

/// What `owner`'s row shows from the hotkeys' `status` (`None`: none registered).
pub fn assigned(status: Option<&HotkeysStatus>, owner: &str) -> Assigned {
    let shown = |problem, ask| Assigned {
        key: None,
        problem,
        ask,
    };
    let Some(status) = status else {
        return shown(None, false);
    };
    match &status.state {
        HotkeysState::Pending | HotkeysState::Ready => Assigned {
            key: match status.binding(owner) {
                HotkeyBinding::Active { shown } => shown.clone(),
                HotkeyBinding::Unassigned | HotkeyBinding::Failed { .. } => None,
            },
            problem: None,
            ask: false,
        },
        HotkeysState::Cancelled => shown(None, true),
        HotkeysState::DesktopFileMissing => shown(
            Some(crate::key!("settings.hotkeys.desktop_file_missing")),
            false,
        ),
        HotkeysState::Unsupported => {
            shown(Some(crate::key!("settings.hotkeys.unsupported")), false)
        }
        HotkeysState::Failed(_) => shown(Some(crate::key!("settings.hotkeys.failed")), false),
    }
}

/// The read-only value of `owner`'s hotkey row. Where the desktop assigns the keys it is the
/// key the desktop gave (with the way to ask again or what went wrong); elsewhere `configured`,
/// the setting's text as shown, and why `current`, the text tried, did not register.
pub fn field(owner: &'static str, configured: String, current: String) -> Control {
    Control::custom("hotkey", move |_, _, cx| {
        if !crate::i18n::words().desktop_assigns_hotkeys {
            return configured_text(&configured, problem(cx, owner, &current)).into_any_element();
        }
        let shown = assigned(status(cx), owner);
        let key = shown.key.unwrap_or_else(|| t!("settings.hotkeys.none"));
        let text = match shown.problem {
            Some(problem) => format!("{key} — {}", t!(problem)),
            None => key,
        };
        let row = h_flex()
            .gap_2()
            .items_center()
            .child(div().text_sm().child(text));
        if !shown.ask {
            return row.into_any_element();
        }
        row.child(
            Button::new(SharedString::from(format!("hotkeys-ask-{owner}")))
                .label(t!("settings.hotkeys.assign"))
                .small()
                .on_click(|_, _, cx| ask_again(cx)),
        )
        .into_any_element()
    })
}

/// `text`, with what kept it from registering.
fn configured_text(text: &str, problem: Option<HotkeyProblem>) -> Div {
    let shown = match problem {
        Some(problem) => format!("{text} — {}", t!(problem.text_key())),
        None => text.to_string(),
    };
    div().text_sm().child(shown)
}

/// The description of a hotkey row: where the desktop assigns the keys, where to change them;
/// elsewhere `in_config`, the key of the text that names the setting in the config file.
pub fn description(in_config: &'static str) -> Text {
    if crate::i18n::words().desktop_assigns_hotkeys {
        Text::Key(crate::key!("settings.hotkeys.desktop_description"))
    } else {
        Text::Key(in_config)
    }
}

/// The description of a hotkey setting for the CLI and agents: `$text`, plus, where the desktop
/// assigns the keys, that the setting is only the key proposed the first time.
#[macro_export]
macro_rules! hotkey_setting_description {
    ($text:literal) => {
        if $crate::i18n::words().desktop_assigns_hotkeys {
            concat!(
                $text,
                " On this desktop it is only the key Toolcrab proposes; the desktop assigns the \
                 key and keeps it."
            )
        } else {
            $text
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: HotkeysState) -> HotkeysStatus {
        HotkeysStatus {
            state,
            bindings: vec![
                (
                    "open",
                    HotkeyBinding::Active {
                        shown: Some("Shift+Super+T".into()),
                    },
                ),
                ("island", HotkeyBinding::Unassigned),
                (
                    "clipboard",
                    HotkeyBinding::Failed {
                        message: "taken".into(),
                        taken: true,
                    },
                ),
            ],
        }
    }

    fn nothing(problem: Option<&'static str>, ask: bool) -> Assigned {
        Assigned {
            key: None,
            problem,
            ask,
        }
    }

    #[test]
    fn a_row_shows_the_key_the_desktop_gave_while_the_hotkeys_work() {
        for state in [HotkeysState::Ready, HotkeysState::Pending] {
            let now = status(state);
            assert_eq!(
                assigned(Some(&now), "open").key.as_deref(),
                Some("Shift+Super+T")
            );
            assert_eq!(assigned(Some(&now), "island"), nothing(None, false));
            assert_eq!(assigned(Some(&now), "clipboard"), nothing(None, false));
            assert_eq!(
                assigned(Some(&now), "stranger"),
                nothing(None, false),
                "an id the status does not know"
            );
        }
        let asked = HotkeysStatus {
            state: HotkeysState::Ready,
            bindings: vec![("open", HotkeyBinding::Active { shown: None })],
        };
        assert_eq!(
            assigned(Some(&asked), "open"),
            nothing(None, false),
            "a key not worded by the desktop is none of its"
        );
        assert_eq!(
            assigned(None, "open"),
            nothing(None, false),
            "none registered"
        );
    }

    #[test]
    fn a_row_offers_to_ask_again_after_a_dismissed_dialog_and_says_other_failures() {
        let cancelled = status(HotkeysState::Cancelled);
        assert_eq!(assigned(Some(&cancelled), "open"), nothing(None, true));
        assert_eq!(assigned(Some(&cancelled), "island"), nothing(None, true));
        for (state, problem) in [
            (
                HotkeysState::DesktopFileMissing,
                "settings.hotkeys.desktop_file_missing",
            ),
            (HotkeysState::Unsupported, "settings.hotkeys.unsupported"),
            (
                HotkeysState::Failed("no bus".into()),
                "settings.hotkeys.failed",
            ),
        ] {
            let now = status(state);
            assert_eq!(assigned(Some(&now), "open"), nothing(Some(problem), false));
        }
    }

    #[test]
    fn the_desktop_texts_are_in_every_language() {
        for key in [
            "settings.hotkeys.none",
            "settings.hotkeys.assign",
            "settings.hotkeys.desktop_description",
            "settings.hotkeys.desktop_file_missing",
            "settings.hotkeys.unsupported",
            "settings.hotkeys.failed",
        ] {
            for language in crate::i18n::LANGUAGES {
                let text = crate::i18n::text_in(language.code, key, &[]);
                assert!(
                    !text.is_empty() && text != key,
                    "{key} in {}",
                    language.code
                );
            }
        }
    }

    #[test]
    fn a_problem_is_shown_only_for_the_text_that_was_tried() {
        let mut problems = Problems::default();
        assert_eq!(problems.get("island", ""), None, "nothing tried");
        problems.set("island", " cmd+shift+k ", Some(HotkeyProblem::Taken));
        assert_eq!(
            problems.get("island", "cmd+shift+k"),
            Some(HotkeyProblem::Taken)
        );
        assert_eq!(
            problems.get("island", "cmd+shift+k  "),
            Some(HotkeyProblem::Taken)
        );
        assert_eq!(problems.get("island", "cmd+shift+j"), None, "changed since");
        assert_eq!(problems.get("island", "CMD+SHIFT+K"), None);
        assert_eq!(problems.get("island", ""), None, "removed since");
        assert_eq!(
            problems.get("clipboard", "cmd+shift+k"),
            None,
            "other owner"
        );
        problems.set("island", "cmd+shift+k", None);
        assert_eq!(
            problems.get("island", "cmd+shift+k"),
            None,
            "registered later"
        );
    }

    #[test]
    fn every_hotkey_problem_has_its_text_in_every_language() {
        for (problem, english) in [
            (
                HotkeyProblem::Taken,
                "another app already uses this combination.",
            ),
            (
                HotkeyProblem::Duplicate,
                "another Toolcrab hotkey already uses this combination.",
            ),
        ] {
            let key = problem.text_key();
            assert_eq!(crate::i18n::text_in("en", key, &[]), english);
            for language in crate::i18n::LANGUAGES {
                let text = crate::i18n::text_in(language.code, key, &[]);
                assert!(
                    !text.is_empty() && text != key,
                    "{key} in {}",
                    language.code
                );
            }
        }
    }

    #[test]
    fn a_hotkey_setting_says_it_is_a_proposal_only_where_the_desktop_assigns_the_keys() {
        let described = crate::hotkey_setting_description!("Opens it; empty for none.");
        if crate::i18n::words().desktop_assigns_hotkeys {
            assert_eq!(
                described,
                "Opens it; empty for none. On this desktop it is only the key Toolcrab \
                 proposes; the desktop assigns the key and keeps it."
            );
        } else {
            assert_eq!(described, "Opens it; empty for none.");
        }
    }
}
