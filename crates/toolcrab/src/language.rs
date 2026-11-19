//! The language of the windows: `[general] language`, `"system"` (the first macOS language
//! Toolcrab has) or a locale code. A change applies at once: views look their texts up when
//! drawn (an input keeps its placeholder until its view sets it again), so a redraw of every
//! window is enough.

use gpui::App;
use serde_json::json;
use toolcrab_core::Settings;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_ui::i18n;

use crate::settings;

pub(crate) const SECTION: &str = "general";
pub(crate) const KEY: &str = "language";
pub const SYSTEM: &str = "system";

/// The words the setting takes: `"system"`, then the code of every language with a file.
pub fn words() -> Vec<&'static str> {
    std::iter::once(SYSTEM).chain(i18n::available()).collect()
}

/// `[general] language` for the settings registry.
pub fn setting() -> SettingSpec {
    SettingSpec::new(
        SECTION,
        KEY,
        "Language",
        Kind::Enum(words()),
        json!(SYSTEM),
        "The language of Toolcrab's windows: system (the first macOS language Toolcrab has) or \
         a language code.",
    )
    .page("General")
}

/// The saved word; a missing or non-text value is `"system"`. An unknown word is kept, and
/// `i18n::resolve` reads it as system.
pub fn chosen_of(settings: &Settings) -> &str {
    settings
        .other
        .get(SECTION)
        .and_then(|section| section.get(KEY))
        .and_then(|value| value.as_str())
        .unwrap_or(SYSTEM)
}

pub fn chosen(cx: &App) -> String {
    chosen_of(settings::get(cx)).to_string()
}

/// The locale `settings` ask for on this Mac.
pub fn locale_of(settings: &Settings) -> &'static str {
    i18n::resolve(
        chosen_of(settings),
        &toolcrab_platform::preferred_languages(),
        &i18n::available(),
    )
}

/// Sets the locale at start, before any window exists.
pub fn init(settings: &Settings) {
    i18n::set_locale(locale_of(settings));
}

/// Applies the saved choice: sets the locale and redraws every window.
pub fn apply(cx: &mut App) {
    i18n::set_locale(locale_of(settings::get(cx)));
    crate::retitle_menus(cx);
    cx.refresh_windows();
}

/// Saves `word` as `[general] language` and applies it.
pub fn set(word: &str, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(SECTION, KEY, word));
    apply(cx);
}

/// The choices of the Settings select: "System" in the current language, then each
/// language with a file under its own name.
pub fn choices() -> Vec<(&'static str, String)> {
    words()
        .into_iter()
        .map(|word| {
            let label = match word {
                SYSTEM => toolcrab_ui::t!("settings.general.language.system"),
                code => i18n::name(code).unwrap_or(code).to_string(),
            };
            (word, label)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_start_with_system_and_list_only_languages_with_a_file() {
        let words = words();
        assert_eq!(words[0], SYSTEM);
        assert_eq!(words[1], i18n::SOURCE);
        assert_eq!(&words[1..], i18n::available());
        assert!(words[1..].iter().all(|code| i18n::name(code).is_some()));
    }

    #[test]
    fn the_choices_name_system_in_english_and_each_language_natively() {
        let choices = choices();
        assert_eq!(choices[0], (SYSTEM, "System".to_string()));
        assert_eq!(choices[1], ("en", "English".to_string()));
        assert_eq!(choices.len(), words().len());
    }

    #[test]
    fn the_saved_word_falls_back_to_system() {
        let mut settings = Settings::default();
        assert_eq!(chosen_of(&settings), SYSTEM, "no [general]");
        settings.set_key(SECTION, "tab_order", vec!["audio".to_string()]);
        assert_eq!(chosen_of(&settings), SYSTEM, "no key");
        settings.set_key(SECTION, KEY, "en");
        assert_eq!(chosen_of(&settings), "en");
        settings.set_key(SECTION, KEY, "klingon");
        assert_eq!(
            chosen_of(&settings),
            "klingon",
            "kept; resolve reads it as system"
        );
        settings.set_key(SECTION, KEY, 7);
        assert_eq!(chosen_of(&settings), SYSTEM, "not text");
        let mut broken = Settings::default();
        broken.other.insert(SECTION.into(), 1_i64.into());
        assert_eq!(chosen_of(&broken), SYSTEM, "[general] broken");
    }

    #[test]
    fn a_fixed_english_choice_resolves_to_english_whatever_the_mac_says() {
        let mut settings = Settings::default();
        settings.set_key(SECTION, KEY, "en");
        assert_eq!(locale_of(&settings), "en");
    }
}
