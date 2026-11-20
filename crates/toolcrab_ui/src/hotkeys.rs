//! Why a global hotkey from the settings did not register, so the Settings page can say it
//! (the log alone is not seen). Keyed by its owner: `"island"` or a feature id.

use std::collections::BTreeMap;

use gpui::{App, Global};

/// What went wrong with a hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyProblem {
    /// Another app (or the system) holds the combination.
    Taken,
}

impl HotkeyProblem {
    /// The key of the text that says it.
    pub fn text_key(self) -> &'static str {
        match self {
            HotkeyProblem::Taken => crate::key!("settings.hotkey_taken"),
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_taken_hotkey_has_its_text_in_every_language() {
        let key = HotkeyProblem::Taken.text_key();
        assert_eq!(
            crate::i18n::text_in("en", key, &[]),
            "another app already uses this combination."
        );
        for language in crate::i18n::LANGUAGES {
            let text = crate::i18n::text_in(language.code, key, &[]);
            assert!(!text.is_empty() && text != key, "{}", language.code);
        }
    }
}
