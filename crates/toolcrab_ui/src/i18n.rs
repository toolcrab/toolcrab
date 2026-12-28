//! The UI texts in the user's language. One YAML file per language in this crate's `locales/`
//! (`en.yml` is the source and the fallback), compiled in by `rust-i18n`, which also holds the
//! current locale that gpui-component's own texts follow. Look a text up with [`t!`](crate::t)
//! and a count with [`tn!`](crate::tn); both read the current locale. A key kept as data (a
//! section's title) is written [`key!`](crate::key) and looked up when drawn. Sizes, shares,
//! clock times, short minutes, relative times and bare counts in the UI go through [`bytes`],
//! [`percent`], [`clock`], [`minutes`], [`ago`], [`count`] and [`pixels`], so each kind is
//! formatted in one place.
//!
//! A text that names a thing of the OS takes the OS's words ([`toolcrab_platform::os_words()`]) as
//! placeholders, `%{file_manager}` or `%{cmd}P` (see [`text_for`]); where the grammar of a language
//! changes with the word, the key has a `macos` and an `others` text instead.
//!
//! Tests must not change the current locale (it is one global for every test thread): they
//! assert through English, the locale until something sets another one, or name a locale with
//! [`text_in`] / [`plural_in`] / [`ago_in`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;

use icu_plurals::{PluralCategory, PluralRules, PluralRulesPreferences};
use toolcrab_core::notice::Label;
use toolcrab_platform::OsWords;
use toolcrab_platform::os_words::{LINUX, MACOS, WINDOWS, os_words};

rust_i18n::i18n!("locales", fallback = "en");

/// The source language, used where a text is missing.
pub const SOURCE: &str = "en";

/// A language Toolcrab can be shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// The locale code, also the file name in `locales/` and the `[general] language` word.
    pub code: &'static str,
    /// Its name in that language; never translated.
    pub name: &'static str,
    /// The `<lproj>.lproj` folder macOS expects for it in the app bundle.
    pub lproj: &'static str,
}

/// Every language Toolcrab knows, in the order the language choice lists them.
pub const LANGUAGES: [Language; 12] = [
    Language {
        code: "en",
        name: "English",
        lproj: "en",
    },
    Language {
        code: "uk",
        name: "Українська",
        lproj: "uk",
    },
    Language {
        code: "ru",
        name: "Русский",
        lproj: "ru",
    },
    Language {
        code: "de",
        name: "Deutsch",
        lproj: "de",
    },
    Language {
        code: "es-419",
        name: "Español (Latinoamérica)",
        lproj: "es-419",
    },
    Language {
        code: "es-ES",
        name: "Español (España)",
        lproj: "es",
    },
    Language {
        code: "fr-CA",
        name: "Français (Canada)",
        lproj: "fr-CA",
    },
    Language {
        code: "fr-FR",
        name: "Français (France)",
        lproj: "fr",
    },
    Language {
        code: "it",
        name: "Italiano",
        lproj: "it",
    },
    Language {
        code: "ja",
        name: "日本語",
        lproj: "ja",
    },
    Language {
        code: "pt-BR",
        name: "Português (Brasil)",
        lproj: "pt-BR",
    },
    Language {
        code: "tr",
        name: "Türkçe",
        lproj: "tr",
    },
];

/// The gpui-component texts Toolcrab's windows can show, as the toolkit names them: the text
/// fields' context menu, the number field's buttons (for VoiceOver) and the Settings window's
/// search. Their translations are the `gpui_component.*` keys of the locale files.
pub const TOOLKIT_KEYS: [&str; 10] = [
    "Input.Cut",
    "Input.Copy",
    "Input.Paste",
    "Input.Select All",
    "Input.Increment",
    "Input.Decrement",
    "Settings.search_placeholder",
    "Settings.no_results",
    "Settings.no_results_description",
    "Settings.Reset All",
];

/// Lets gpui-component find its texts in Toolcrab's locale files first (the `gpui_component`
/// keys), so they follow Toolcrab's languages and words. Call once at start; later calls do
/// nothing (the toolkit accepts its extension only once).
///
/// Decision record: `docs/adr/0057-gpui-and-toolkit-workarounds.md`.
pub fn init() {
    static EXTEND: std::sync::Once = std::sync::Once::new();
    EXTEND.call_once(|| gpui_component::_rust_i18n_extend(_rust_i18n_backend(), "gpui_component"));
}

/// The codes of the languages that have a file, in [`LANGUAGES`] order; English is always one.
pub fn available() -> Vec<&'static str> {
    let compiled = _rust_i18n_backend().available_locales();
    LANGUAGES
        .iter()
        .map(|language| language.code)
        .filter(|code| compiled.iter().any(|locale| locale == code))
        .collect()
}

/// The native name of `code`; `None` for a code Toolcrab does not know.
pub fn name(code: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|language| language.code == code)
        .map(|language| language.name)
}

/// The native name of each language of speech the app can listen to or read, by its ISO 639-1
/// code, in the order dictation offers them.
pub const SPEECH_LANGUAGE_NAMES: [(&str, &str); 44] = [
    ("es", "Español"),
    ("it", "Italiano"),
    ("en", "English"),
    ("pt", "Português"),
    ("de", "Deutsch"),
    ("ja", "日本語"),
    ("ru", "Русский"),
    ("pl", "Polski"),
    ("fr", "Français"),
    ("ca", "Català"),
    ("nl", "Nederlands"),
    ("id", "Bahasa Indonesia"),
    ("tr", "Türkçe"),
    ("ms", "Bahasa Melayu"),
    ("uk", "Українська"),
    ("sv", "Svenska"),
    ("vi", "Tiếng Việt"),
    ("no", "Norsk"),
    ("fi", "Suomi"),
    ("th", "ไทย"),
    ("ko", "한국어"),
    ("ro", "Română"),
    ("sk", "Slovenčina"),
    ("tl", "Tagalog"),
    ("hr", "Hrvatski"),
    ("da", "Dansk"),
    ("cs", "Čeština"),
    ("ar", "العربية"),
    ("bg", "Български"),
    ("el", "Ελληνικά"),
    ("gl", "Galego"),
    ("zh", "中文"),
    ("mk", "Македонски"),
    ("ta", "தமிழ்"),
    ("bs", "Bosanski"),
    ("hu", "Magyar"),
    ("ur", "اردو"),
    ("et", "Eesti"),
    ("hi", "हिन्दी"),
    ("sl", "Slovenščina"),
    ("lv", "Latviešu"),
    ("az", "Azərbaycanca"),
    ("sr", "Српски"),
    ("he", "עברית"),
];

/// The native name of speech language `code`; the code itself for one not in
/// [`SPEECH_LANGUAGE_NAMES`].
pub fn speech_language_name(code: &str) -> &str {
    SPEECH_LANGUAGE_NAMES
        .iter()
        .find(|(known, _)| *known == code)
        .map_or(code, |(_, name)| name)
}

/// The locale to show for the `[general] language` word `chosen`: that language when it is
/// `available`; otherwise (also for `"system"` and unknown words) the first of the OS
/// languages `system` (most preferred first) that maps to an available one; else English.
pub fn resolve(chosen: &str, system: &[impl AsRef<str>], available: &[&str]) -> &'static str {
    let has = |code: &str| available.contains(&code);
    if let Some(language) = LANGUAGES.iter().find(|l| l.code == chosen && has(l.code)) {
        return language.code;
    }
    system
        .iter()
        .filter_map(|tag| system_language(tag.as_ref()))
        .find(|code| has(code))
        .unwrap_or(SOURCE)
}

/// The Toolcrab language for one OS language tag such as `uk-UA`, `es-419` or `pt_BR`
/// (any case; a POSIX `.UTF-8` or `@…` tail is ignored); `None` for a language it does not
/// know. Spanish of Spain (and plain `es`) is `es-ES`, every other Spanish `es-419`; French of
/// Canada is `fr-CA`, every other French `fr-FR`; every Portuguese is `pt-BR`.
pub fn system_language(tag: &str) -> Option<&'static str> {
    Some(
        match (primary_subtag(tag).as_str(), region(tag).as_deref()) {
            ("en", _) => "en",
            ("uk", _) => "uk",
            ("ru", _) => "ru",
            ("de", _) => "de",
            ("es", None | Some("es")) => "es-ES",
            ("es", _) => "es-419",
            ("fr", Some("ca")) => "fr-CA",
            ("fr", _) => "fr-FR",
            ("it", _) => "it",
            ("ja", _) => "ja",
            ("pt", _) => "pt-BR",
            ("tr", _) => "tr",
            _ => return None,
        },
    )
}

/// The language subtag of an OS language tag, lower-cased: `uk-UA` → `uk`, `pt_BR.UTF-8` → `pt`,
/// `zh-Hant-TW` → `zh`; empty for an empty tag.
pub fn primary_subtag(tag: &str) -> String {
    subtags(tag).next().unwrap_or_default()
}

/// The region subtag of an OS language tag, lower-cased: `pt_BR.UTF-8` → `br`, `es-Latn-419` →
/// `419`; `None` for a tag without one. Extensions (`-u-…`, `-x-…`) are not looked into.
pub fn region(tag: &str) -> Option<String> {
    subtags(tag)
        .skip(1)
        .take_while(|part| part.len() != 1)
        .find(|part| {
            (part.len() == 2 && part.bytes().all(|b| b.is_ascii_alphabetic()))
                || (part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// The `-` or `_` separated subtags of an OS language tag, lower-cased, without a POSIX
/// `.UTF-8` or `@…` tail.
fn subtags(tag: &str) -> impl Iterator<Item = String> + '_ {
    tag.split(['.', '@'])
        .next()
        .unwrap_or_default()
        .split(['-', '_'])
        .map(str::to_ascii_lowercase)
}

/// Makes `code` the current locale for Toolcrab's and gpui-component's texts. Main thread;
/// redraw the windows afterwards.
pub fn set_locale(code: &str) {
    rust_i18n::set_locale(code);
}

/// The current locale code.
pub fn locale() -> String {
    rust_i18n::locale().to_string()
}

/// The text of `key` in the current locale, with each `%{name}` of `args` filled in. A key
/// that no file has comes back as the key itself.
pub fn text(key: &str, args: &[(&str, &dyn Display)]) -> String {
    text_in(&rust_i18n::locale(), key, args)
}

/// The text of `label` in the current language: a key is looked up, plain text is kept.
pub fn label_text(label: &Label) -> String {
    match label {
        Label::Plain(text) => text.clone(),
        Label::Key { key, count, args } => {
            let args: Vec<(&str, &dyn Display)> = args
                .iter()
                .map(|(name, value)| (*name, value as &dyn Display))
                .collect();
            match count {
                Some(count) => plural(key, *count, &args),
                None => text(key, &args),
            }
        }
    }
}

/// The OS words the texts take: this OS's ([`toolcrab_platform::os_words()`]), or another's when
/// `TOOLCRAB_OS_WORDS` names one (`macos`, `linux`, `windows`), read once. The tests that check
/// English texts run with `macos` on other systems (CI sets it); it also previews another OS's
/// texts.
pub fn words() -> OsWords {
    static WORDS: std::sync::OnceLock<OsWords> = std::sync::OnceLock::new();
    *WORDS.get_or_init(|| match std::env::var("TOOLCRAB_OS_WORDS").as_deref() {
        Ok("macos") => MACOS,
        Ok("linux") => LINUX,
        Ok("windows") => WINDOWS,
        _ => os_words(),
    })
}

/// An English text of a registry (a setting's, a feature's, a command's) written per OS like a
/// locale key: `macos` as it is with the macOS words, else `others` with the OS placeholders
/// filled from [`words`]. Filled once per text, so it lives as long as the program.
pub fn english(macos: &'static str, others: &'static str) -> &'static str {
    static FILLED: std::sync::Mutex<BTreeMap<&'static str, &'static str>> =
        std::sync::Mutex::new(BTreeMap::new());
    let words = words();
    if words.texts == MACOS.texts {
        return macos;
    }
    let mut filled = FILLED.lock().unwrap_or_else(|poison| poison.into_inner());
    filled
        .entry(others)
        .or_insert_with(|| english_for(&words, macos, others).leak())
}

/// [`english`] with the words of the OS `os`.
pub fn english_for(os: &OsWords, macos: &str, others: &str) -> String {
    if os.texts == MACOS.texts {
        macos.to_string()
    } else {
        fill(SOURCE, os, others, &[])
    }
}

/// [`text`] in `locale`.
pub fn text_in(locale: &str, key: &str, args: &[(&str, &dyn Display)]) -> String {
    text_for(locale, &words(), key, args)
}

/// [`text_in`] with the words of the OS `os`: a key written per OS (`<key>.macos` and
/// `<key>.others`) reads the form for `os`, and the OS placeholders (`%{os}`, `%{computer}`,
/// `%{tray}`, `%{file_manager}`, `%{settings_app}`, `%{terminal}`; the modifiers `%{cmd}`,
/// `%{alt}`, `%{ctrl}`, `%{shift}` as a shortcut starts with them, `⌘` or `Ctrl+`, and alone
/// as `%{cmd_key}`, … `Ctrl`) get `os`'s words in `locale`.
pub fn text_for(locale: &str, os: &OsWords, key: &str, args: &[(&str, &dyn Display)]) -> String {
    let found = _rust_i18n_try_translate(locale, key)
        .or_else(|| _rust_i18n_try_translate(locale, format!("{key}.{}", os.texts)));
    fill(locale, os, found.as_deref().unwrap_or(key), args)
}

/// `key` (a shortcut's last key) after the primary modifier: `⌘1`, `Ctrl+1`.
pub fn primary_shortcut(key: &str) -> String {
    let os = words();
    format!("{}{}{key}", word(&locale(), os.command), os.key_join)
}

/// `key` without the last part a text written per OS adds (`macos`, `others`).
pub fn without_os_part(key: &str) -> &str {
    [MACOS.texts, LINUX.texts]
        .iter()
        .find_map(|part| key.strip_suffix(part)?.strip_suffix('.'))
        .unwrap_or(key)
}

fn word(locale: &str, key: &str) -> String {
    _rust_i18n_try_translate(locale, key).map_or_else(|| key.to_string(), |word| word.into_owned())
}

/// The OS placeholders of [`text_for`] with `os`'s words in `locale`.
fn os_args(locale: &str, os: &OsWords) -> Vec<(&'static str, String)> {
    let mut args = vec![("os", os.name.to_string())];
    for (name, key) in [
        ("computer", os.computer),
        ("tray", os.tray),
        ("file_manager", os.file_manager),
        ("settings_app", os.settings_app),
        ("terminal", os.terminal),
    ] {
        args.push((name, word(locale, key)));
    }
    for (name, alone, key) in [
        ("cmd", "cmd_key", os.command),
        ("alt", "alt_key", os.option),
        ("ctrl", "ctrl_key", os.control),
        ("shift", "shift_key", os.shift),
    ] {
        let word = word(locale, key);
        args.push((name, format!("{word}{}", os.key_join)));
        args.push((alone, word));
    }
    args
}

/// The form of plural `key` for `count` in the current locale, with `%{count}` and `args`
/// filled in.
pub fn plural(key: &str, count: u64, args: &[(&str, &dyn Display)]) -> String {
    plural_in(&rust_i18n::locale(), key, count, args)
}

/// [`plural`] in `locale`. The form comes from the first locale of the fallback chain
/// (`es-419`, `es`, English) that has the key, by that locale's plural rules, so an English
/// fallback reads as English; a missing form is taken from `other`.
pub fn plural_in(locale: &str, key: &str, count: u64, args: &[(&str, &dyn Display)]) -> String {
    let backend = _rust_i18n_backend();
    let form = fallback_chain(locale).into_iter().find_map(|locale| {
        let other = backend.translate(locale, &format!("{key}.other"))?;
        let category = category(locale, count);
        Some(
            backend
                .translate(locale, &format!("{key}.{category}"))
                .unwrap_or(other),
        )
    });
    let mut all: Vec<(&str, &dyn Display)> = vec![("count", &count)];
    all.extend_from_slice(args);
    fill(locale, &words(), form.as_deref().unwrap_or(key), &all)
}

/// `locale`, its parents (`es-419` → `es`) and English, without repeats.
fn fallback_chain(locale: &str) -> Vec<&str> {
    let mut chain = vec![locale];
    let mut rest = locale;
    while let Some(end) = rest.rfind('-') {
        rest = &rest[..end];
        chain.push(rest);
    }
    if !chain.contains(&SOURCE) {
        chain.push(SOURCE);
    }
    chain
}

fn fill(locale: &str, os: &OsWords, text: &str, args: &[(&str, &dyn Display)]) -> String {
    if !text.contains("%{") {
        return text.to_string();
    }
    let os_args = os_args(locale, os);
    let names: Vec<&str> = args
        .iter()
        .map(|(name, _)| *name)
        .chain(os_args.iter().map(|(name, _)| *name))
        .collect();
    let values: Vec<String> = args
        .iter()
        .map(|(_, value)| value.to_string())
        .chain(os_args.into_iter().map(|(_, value)| value))
        .collect();
    rust_i18n::replace_patterns(text, &names, &values)
}

fn rules(locale: &str) -> Option<PluralRules> {
    let prefs = PluralRulesPreferences::from_locale_strict(&locale.parse().ok()?)
        .unwrap_or_else(|prefs| prefs);
    PluralRules::try_new_cardinal(prefs).ok()
}

fn category_name(category: PluralCategory) -> &'static str {
    match category {
        PluralCategory::Zero => "zero",
        PluralCategory::One => "one",
        PluralCategory::Two => "two",
        PluralCategory::Few => "few",
        PluralCategory::Many => "many",
        PluralCategory::Other => "other",
    }
}

/// The CLDR plural category (`one`, `few`, …) of `count` in `locale`; `other` for a locale
/// without rules.
pub fn category(locale: &str, count: u64) -> &'static str {
    rules(locale).map_or("other", |rules| category_name(rules.category_for(count)))
}

/// The plural categories CLDR uses in `locale`, in CLDR order; `other` is always one.
pub fn categories(locale: &str) -> Vec<&'static str> {
    rules(locale).map_or(vec!["other"], |rules| {
        rules.categories().map(category_name).collect()
    })
}

/// The texts of `locale` as compiled in, by key; empty for a locale without a file.
pub fn messages(locale: &str) -> BTreeMap<String, String> {
    _rust_i18n_backend()
        .messages_for_locale(locale)
        .unwrap_or_default()
        .into_iter()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

/// A size in bytes: `1.5 GB`, `512 MB`, `0 B`; binary units with the short names Activity
/// Monitor uses, one decimal from GB on.
pub fn bytes(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < 4 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = |unit: usize| if unit >= 3 { 1 } else { 0 };
    let scale = 10f64.powi(decimals(unit));
    if (value * scale).round() / scale >= 1024.0 && unit < 4 {
        value /= 1024.0;
        unit += 1;
    }
    let value = format!("{value:.decimals$}", decimals = decimals(unit) as usize);
    match unit {
        0 => crate::t!("format.bytes.b", value = value),
        1 => crate::t!("format.bytes.kb", value = value),
        2 => crate::t!("format.bytes.mb", value = value),
        3 => crate::t!("format.bytes.gb", value = value),
        _ => crate::t!("format.bytes.tb", value = value),
    }
}

/// A share in percent, rounded to a whole number: `42%`.
pub fn percent(value: f64) -> String {
    crate::t!("format.percent", value = format!("{value:.0}"))
}

/// A share in percent with one decimal below 10 (`0.4%`, `9.9%`), whole from there (`312%`).
pub fn percent_fine(value: f64) -> String {
    let value = if value < 9.95 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    crate::t!("format.percent", value = value)
}

/// A ratio to one with two decimals: `4.48:1`.
pub fn ratio(value: f64) -> String {
    crate::t!("format.ratio", value = format!("{value:.2}"))
}

/// A time on a clock face: `0:59`, `12:05`, `1:02:03`, rounded up to the whole second so a
/// running countdown never shows 0:00.
pub fn clock(time: std::time::Duration) -> String {
    let seconds = time.as_secs() + u64::from(time.subsec_nanos() > 0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// A compact age from `seconds`: `now` under a minute, then `N m`, `N h`, `N d`.
pub fn age(seconds: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    match seconds {
        0..MINUTE => crate::t!("format.age.now"),
        MINUTE..HOUR => crate::tn!("format.age.minutes", seconds / MINUTE),
        HOUR..DAY => crate::tn!("format.age.hours", seconds / HOUR),
        _ => crate::tn!("format.age.days", seconds / DAY),
    }
}

/// A whole number of minutes in short: `5m`.
pub fn minutes(count: u64) -> String {
    crate::t!("format.minutes", count = count)
}

/// How long ago, from `seconds`: "just now" under a minute, then whole minutes, hours and
/// days.
pub fn ago(seconds: u64) -> String {
    ago_in(&locale(), seconds)
}

/// [`ago`] in `locale`.
pub fn ago_in(locale: &str, seconds: u64) -> String {
    let (key, count) = match seconds {
        0..60 => return text_in(locale, crate::key!("format.ago.just_now"), &[]),
        60..3600 => (crate::key!("format.ago.minutes"), seconds / 60),
        3600..86_400 => (crate::key!("format.ago.hours"), seconds / 3600),
        _ => (crate::key!("format.ago.days"), seconds / 86_400),
    };
    plural_in(locale, key, count, &[])
}

/// A bare count (a badge, a number beside a label).
pub fn count(count: u64) -> String {
    count.to_string()
}

/// An image size in pixels: `800 × 600`.
pub fn pixels(width: u32, height: u32) -> String {
    crate::t!("format.pixels", width = width, height = height)
}

/// What is wrong with a translation, found by [`check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// English has the key, the translation does not (for a plural key: no form at all).
    MissingKey(String),
    /// The translation has a key English does not have, or a plural form its language does
    /// not use.
    UnknownKey(String),
    /// A plural key lacks a form its language needs.
    MissingCategory { key: String, category: &'static str },
    /// The English text has `%{name}`, the translation does not.
    MissingPlaceholder { key: String, name: String },
    /// The translation has `%{name}`, the English text does not; it would be shown as typed.
    UnknownPlaceholder { key: String, name: String },
}

/// Compares the texts of `locale` (`messages`) with the English ones: every key, every plural
/// form CLDR wants for `locale`, and every placeholder. A plural key is one whose English has
/// an `other` form; each form of a translation is compared with the English `other`.
pub fn check(
    english: &BTreeMap<String, String>,
    locale: &str,
    messages: &BTreeMap<String, String>,
) -> Vec<Problem> {
    let plurals: BTreeSet<&str> = english
        .keys()
        .filter_map(|key| key.strip_suffix(".other"))
        .collect();
    let is_form = |key: &str| {
        key.rsplit_once('.').is_some_and(|(base, category)| {
            plurals.contains(base) && PluralCategory::get_for_cldr_string(category).is_some()
        })
    };
    let mut wanted: BTreeMap<String, &str> = english
        .iter()
        .filter(|(key, _)| !is_form(key))
        .map(|(key, text)| (key.clone(), text.as_str()))
        .collect();
    let mut problems = Vec::new();
    for base in &plurals {
        let reference = english[&format!("{base}.other")].as_str();
        let prefix = format!("{base}.");
        let any_form = messages.keys().any(|key| {
            key.strip_prefix(&prefix)
                .is_some_and(|rest| !rest.contains('.'))
        });
        for category in categories(locale) {
            let key = format!("{base}.{category}");
            if messages.contains_key(&key) {
                wanted.insert(key, reference);
            } else if any_form {
                problems.push(Problem::MissingCategory {
                    key: base.to_string(),
                    category,
                });
            }
        }
        if !any_form {
            problems.push(Problem::MissingKey(base.to_string()));
        }
    }
    for (key, reference) in &wanted {
        let Some(text) = messages.get(key) else {
            if !is_form(key) {
                problems.push(Problem::MissingKey(key.clone()));
            }
            continue;
        };
        let (want, have) = (placeholders(reference), placeholders(text));
        for name in want.difference(&have) {
            problems.push(Problem::MissingPlaceholder {
                key: key.clone(),
                name: name.to_string(),
            });
        }
        for name in have.difference(&want) {
            problems.push(Problem::UnknownPlaceholder {
                key: key.clone(),
                name: name.to_string(),
            });
        }
    }
    for key in messages.keys().filter(|key| !wanted.contains_key(*key)) {
        problems.push(Problem::UnknownKey(key.clone()));
    }
    problems
}

/// The names of the `%{name}` placeholders in `text`.
fn placeholders(text: &str) -> BTreeSet<&str> {
    text.split("%{")
        .skip(1)
        .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
        .collect()
}

/// The text of `key` in the current locale: `t!("timer.section.empty")`, or with placeholders
/// `t!("timer.quick.start", duration = text)`. Each value may be anything that is `Display`.
#[macro_export]
macro_rules! t {
    ($key:expr $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::text(
            $key,
            &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),*],
        )
    };
}

/// A key kept as data, looked up later with [`t!`](crate::t)
/// (`title_key: toolcrab_ui::key!("timer.section.title")`); it is the key itself, written this way
/// so the key check sees it.
#[macro_export]
macro_rules! key {
    ($key:literal) => {
        $key
    };
}

/// The form of a plural key for a count in the current locale, with `%{count}` filled in:
/// `tn!("timer.quick.with_others", others, tooltip = text)`. Never build a plural by hand.
#[macro_export]
macro_rules! tn {
    ($key:expr, $count:expr $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::plural(
            $key,
            $count,
            &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),*],
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn a_speech_language_has_its_native_name_and_an_unknown_code_stays_itself() {
        assert_eq!(speech_language_name("uk"), "Українська");
        assert_eq!(speech_language_name("es"), "Español", "the first");
        assert_eq!(speech_language_name("he"), "עברית", "the last");
        assert_eq!(speech_language_name("cy"), "cy", "not offered: the code");
        assert_eq!(speech_language_name(""), "");
        assert_eq!(speech_language_name("UK"), "UK", "codes are lower case");
        let codes: BTreeSet<&str> = SPEECH_LANGUAGE_NAMES
            .iter()
            .map(|(code, _)| *code)
            .collect();
        assert_eq!(codes.len(), SPEECH_LANGUAGE_NAMES.len(), "each code once");
        for (code, name) in SPEECH_LANGUAGE_NAMES {
            assert!(!name.is_empty() && name != code, "{code}");
        }
    }

    #[test]
    fn every_locale_file_is_a_known_language_and_complete() {
        let english = messages(SOURCE);
        assert!(!english.is_empty());
        assert_eq!(check(&english, SOURCE, &english), [], "English itself");
        let mut problems = BTreeMap::new();
        for locale in _rust_i18n_backend().available_locales() {
            assert!(
                name(&locale).is_some(),
                "locales/{locale}.yml is no known language"
            );
            let found = check(&english, &locale, &messages(&locale));
            if !found.is_empty() {
                problems.insert(locale.to_string(), found);
            }
        }
        assert!(problems.is_empty(), "{problems:#?}");
        let available = available();
        assert_eq!(available[0], SOURCE);
        assert!(available.iter().all(|code| name(code).is_some()));
    }

    #[test]
    fn the_toolkit_keys_are_the_toolkits_own_and_each_language_supplies_them() {
        let toolkit = gpui_component::_rust_i18n_backend();
        let ours: Vec<String> = messages(SOURCE)
            .into_keys()
            .filter_map(|key| key.strip_prefix("gpui_component.").map(String::from))
            .collect();
        let mut listed: Vec<String> = TOOLKIT_KEYS.map(String::from).to_vec();
        listed.sort();
        assert_eq!(ours, listed, "en.yml has exactly the listed toolkit keys");
        for key in TOOLKIT_KEYS {
            assert!(
                toolkit.translate("en", key).is_some(),
                "{key} is no gpui-component key"
            );
        }
    }

    #[test]
    fn the_toolkit_reads_our_texts_for_every_language_and_falls_back_to_our_english() {
        init();
        init();
        for language in LANGUAGES {
            let own = messages(language.code);
            for key in TOOLKIT_KEYS {
                let ours = own
                    .get(&format!("gpui_component.{key}"))
                    .unwrap_or_else(|| panic!("{}: {key}", language.code));
                let shown = gpui_component::_rust_i18n_try_translate(language.code, key);
                assert_eq!(
                    shown.as_deref(),
                    Some(ours.as_str()),
                    "{}: {key}",
                    language.code
                );
            }
        }
        let english = messages(SOURCE);
        for (locale, key) in [("lt", "Input.Copy"), ("de-AT", "Settings.no_results")] {
            let want = match locale {
                "de-AT" => messages("de")[&format!("gpui_component.{key}")].clone(),
                _ => english[&format!("gpui_component.{key}")].clone(),
            };
            let shown = gpui_component::_rust_i18n_try_translate(locale, key);
            assert_eq!(shown.as_deref(), Some(want.as_str()), "{locale}");
        }
        let zh = gpui_component::_rust_i18n_try_translate("zh-CN", "Input.Copy");
        assert_eq!(
            zh.as_deref(),
            Some("复制"),
            "a language only the toolkit has keeps its text"
        );
    }

    #[test]
    fn the_toolkit_menu_words_are_the_files_own_menu_words() {
        for language in LANGUAGES {
            let own = messages(language.code);
            for (toolkit, menu) in [
                ("Input.Cut", "cut"),
                ("Input.Copy", "copy"),
                ("Input.Paste", "paste"),
                ("Input.Select All", "select_all"),
            ] {
                assert_eq!(
                    own[&format!("gpui_component.{toolkit}")],
                    own[&format!("menus.edit.{menu}")],
                    "{}: {toolkit}",
                    language.code
                );
            }
        }
    }

    #[test]
    fn every_language_has_a_file_so_the_choice_lists_all_twelve() {
        let codes: Vec<&str> = LANGUAGES.iter().map(|language| language.code).collect();
        assert_eq!(available(), codes);
    }

    #[test]
    fn plural_forms_come_from_the_language_itself_for_every_count() {
        let keys = [
            "format.ago.minutes",
            "format.age.days",
            "clipboard.notice.files",
            "timer.quick.with_others",
            "homebrew.confirm.upgrade_all",
        ];
        for language in &LANGUAGES[1..] {
            let own = messages(language.code);
            for key in keys {
                for count in [0, 1, 2, 5, 11, 21, 101] {
                    let form = format!("{key}.{}", category(language.code, count));
                    let text = own.get(&form).unwrap_or_else(|| {
                        panic!(
                            "{}: {form} is missing, so {count} falls back",
                            language.code
                        )
                    });
                    assert!(text.contains("%{count}"), "{}: {form}", language.code);
                    let filled = plural_in(language.code, key, count, &[("tooltip", &"x")]);
                    assert!(
                        filled.contains(&count.to_string()),
                        "{}: {filled}",
                        language.code
                    );
                }
            }
        }
    }

    #[test]
    fn the_notice_about_refused_folders_names_its_button_in_every_language() {
        for language in LANGUAGES {
            let code = language.code;
            let text = &messages(code)["launcher.section.files_refused"];
            let button = text_for(code, &MACOS, "settings.permissions.open_settings", &[]);
            assert!(text.contains(&button), "{code}: no “{button}” in {text}");
            assert_eq!(text.matches("%{names}").count(), 1, "{code}: {text}");
        }
    }

    #[test]
    fn no_translation_is_empty_and_plain_words_are_translated() {
        let english = messages(SOURCE);
        let words = [
            "menus.app.settings",
            "menus.edit.paste",
            "timer.action.restart",
            "timer.section.empty",
            "clipboard.notice.copied",
            "clipboard.section.title",
            "audio.section.title",
            "menus.window.minimize.macos",
            "menus.window.minimize.others",
            "popover.footer.quit",
            "format.ago.just_now",
        ];
        for language in &LANGUAGES[1..] {
            let own = messages(language.code);
            for (key, text) in &own {
                assert!(!text.trim().is_empty(), "{}: {key} is empty", language.code);
            }
            for key in words {
                assert_ne!(own.get(key), english.get(key), "{}: {key}", language.code);
            }
        }
    }

    #[test]
    fn the_language_list_has_twelve_distinct_codes_each_a_language_of_its_own() {
        let codes: BTreeSet<&str> = LANGUAGES.iter().map(|l| l.code).collect();
        assert_eq!(codes.len(), 12);
        for language in LANGUAGES {
            assert_eq!(
                system_language(language.code),
                Some(language.code),
                "{language:?}"
            );
            assert!(!categories(language.code).is_empty());
        }
        assert_eq!(name("uk"), Some("Українська"));
        assert_eq!(name("UK"), None, "codes are exact");
        assert_eq!(name("zh-CN"), None);
    }

    #[test]
    fn system_tags_map_with_their_region_case_and_separator() {
        let cases = [
            ("en", Some("en")),
            ("en-GB", Some("en")),
            ("uk-UA", Some("uk")),
            ("ru-UA", Some("ru")),
            ("de-AT", Some("de")),
            ("de-CH", Some("de")),
            ("es", Some("es-ES")),
            ("es-ES", Some("es-ES")),
            ("es_es", Some("es-ES")),
            ("es-419", Some("es-419")),
            ("es-MX", Some("es-419")),
            ("es-US", Some("es-419")),
            ("es-Latn-ES", Some("es-ES")),
            ("es-Latn-AR", Some("es-419")),
            ("es-u-nu-latn", Some("es-ES")),
            ("fr-CA", Some("fr-CA")),
            ("fr_CA", Some("fr-CA")),
            ("fr", Some("fr-FR")),
            ("fr-FR", Some("fr-FR")),
            ("fr-BE", Some("fr-FR")),
            ("fr-CH", Some("fr-FR")),
            ("pt", Some("pt-BR")),
            ("pt_BR", Some("pt-BR")),
            ("pt-PT", Some("pt-BR")),
            ("PT-br", Some("pt-BR")),
            ("it-IT", Some("it")),
            ("ja-JP", Some("ja")),
            ("tr-TR", Some("tr")),
            ("uk_UA.UTF-8", Some("uk")),
            ("de_DE@euro", Some("de")),
            ("zh-Hans-CN", None),
            ("nb-NO", None),
            ("ukr", None),
            ("e", None),
            ("", None),
            ("-", None),
        ];
        for (tag, want) in cases {
            assert_eq!(system_language(tag), want, "{tag:?}");
        }
    }

    #[test]
    fn primary_subtag_is_the_lower_cased_language_of_a_tag() {
        let cases = [
            ("uk-UA", "uk"),
            ("pt_BR.UTF-8", "pt"),
            ("zh-Hant-TW", "zh"),
            ("de_DE@euro", "de"),
            ("FIL", "fil"),
            ("en", "en"),
            ("", ""),
            ("-", ""),
        ];
        for (tag, want) in cases {
            assert_eq!(primary_subtag(tag), want, "{tag:?}");
        }
    }

    #[test]
    fn region_is_the_lower_cased_region_of_a_tag_and_none_of_its_extensions() {
        let cases = [
            ("pt-BR", Some("br")),
            ("pt_BR.UTF-8", Some("br")),
            ("PT-pt", Some("pt")),
            ("es-419", Some("419")),
            ("zh-Hant-TW", Some("tw")),
            ("pt-BR-u-nu-latn", Some("br")),
            ("pt-u-nu-latn", None),
            ("pt-x-pt", None),
            ("de_DE@euro", Some("de")),
            ("pt", None),
            ("br", None),
            ("pt-1a", None),
            ("pt-", None),
            ("", None),
        ];
        for (tag, want) in cases {
            assert_eq!(region(tag).as_deref(), want, "{tag:?}");
        }
    }

    #[test]
    fn resolve_takes_an_available_choice_else_the_first_available_system_language() {
        let only_english = ["en"];
        let several = ["en", "uk", "de", "es-419"];
        let none: [&str; 0] = [];
        assert_eq!(
            resolve("system", &none, &only_english),
            "en",
            "empty OS list"
        );
        assert_eq!(resolve("system", &["uk-UA", "en-US"], &only_english), "en");
        assert_eq!(
            resolve("system", &["uk-UA", "de-DE"], &several),
            "uk",
            "the first"
        );
        assert_eq!(
            resolve("system", &["fr-FR", "de-DE", "uk"], &several),
            "de",
            "skips one without a file"
        );
        assert_eq!(
            resolve("system", &["zh-CN", "es-MX"], &several),
            "es-419",
            "skips an unknown one"
        );
        assert_eq!(
            resolve("system", &["zh-CN", "ko"], &several),
            "en",
            "nothing matches"
        );
        assert_eq!(
            resolve("system", &["", "de"], &several),
            "de",
            "an empty tag"
        );
        assert_eq!(
            resolve("de", &["uk"], &several),
            "de",
            "a fixed choice wins"
        );
        assert_eq!(
            resolve("en", &["uk"], &several),
            "en",
            "English can be chosen"
        );
        assert_eq!(resolve("ja", &["uk"], &several), "uk", "no file: as system");
        assert_eq!(
            resolve("klingon", &["de"], &several),
            "de",
            "an unknown word: as system"
        );
        assert_eq!(resolve("DE", &["uk"], &several), "uk", "codes are exact");
        assert_eq!(resolve("", &none, &none), "en", "nothing at all");
    }

    #[test]
    fn plural_categories_come_from_cldr_for_each_language() {
        assert_eq!(categories("en"), ["one", "other"]);
        assert_eq!(categories("uk"), ["one", "few", "many", "other"]);
        assert_eq!(categories("ru"), ["one", "few", "many", "other"]);
        assert_eq!(categories("ja"), ["other"]);
        assert_eq!(categories("fr-FR"), ["one", "many", "other"]);
        assert_eq!(categories("not a locale"), ["other"]);
        for (locale, count, want) in [
            ("en", 0, "other"),
            ("en", 1, "one"),
            ("en", 2, "other"),
            ("uk", 0, "many"),
            ("uk", 1, "one"),
            ("uk", 2, "few"),
            ("uk", 4, "few"),
            ("uk", 5, "many"),
            ("uk", 11, "many"),
            ("uk", 14, "many"),
            ("uk", 21, "one"),
            ("uk", 22, "few"),
            ("uk", 111, "many"),
            ("ru", 101, "one"),
            ("fr-FR", 0, "one"),
            ("fr-FR", 1, "one"),
            ("fr-FR", 2, "other"),
            ("fr-CA", 1_000_000, "many"),
            ("ja", 1, "other"),
            ("tr", 1, "one"),
            ("pt-BR", 0, "one"),
            ("en", u64::MAX, "other"),
        ] {
            assert_eq!(category(locale, count), want, "{locale} {count}");
        }
    }

    #[test]
    fn texts_fill_placeholders_and_a_missing_key_shows_itself() {
        assert_eq!(text_in("en", "timer.row.done", &[]), "Done");
        assert_eq!(
            text_in(
                "en",
                "timer.quick.left_named",
                &[("label", &"tea"), ("remaining", &"1:00")]
            ),
            "“tea”, 1:00 left"
        );
        assert_eq!(
            text_in(
                "en",
                "timer.quick.left",
                &[("remaining", &"1:00"), ("unused", &1)]
            ),
            "1:00 left",
            "an argument without a placeholder"
        );
        assert_eq!(
            text_in("en", "timer.quick.left", &[]),
            "%{remaining} left",
            "a placeholder without an argument stays"
        );
        assert_eq!(text_in("en", "no.such.key", &[]), "no.such.key");
        assert_eq!(
            text_in("lt", "timer.row.done", &[]),
            "Done",
            "a language without a file"
        );
        assert_eq!(
            text_in("lt-LT", "timer.row.paused", &[]),
            "Paused",
            "through lt"
        );
        assert_ne!(text_in("uk", "timer.row.done", &[]), "Done", "a file wins");
        assert_eq!(
            text_in("de-AT", "timer.row.paused", &[]),
            text_in("de", "timer.row.paused", &[]),
            "a region without a file falls back to its language"
        );
        assert_eq!(
            text_in("tr", "format.percent", &[("value", &50)]),
            "%50",
            "a literal % before a placeholder"
        );
    }

    #[test]
    fn sizes_move_to_the_next_unit_at_1024_and_show_a_decimal_from_gb_on() {
        const GIB: u64 = 1024 * 1024 * 1024;
        for (value, want) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1 KB"),
            (1024 * 1024 - 1, "1 MB"),
            (512 * 1024 * 1024, "512 MB"),
            (GIB, "1.0 GB"),
            (GIB + GIB / 2, "1.5 GB"),
            (GIB * 1024 - 1, "1.0 TB"),
            (128 * GIB, "128.0 GB"),
            (u64::MAX, "16777216.0 TB"),
        ] {
            assert_eq!(bytes(value), want, "{value}");
        }
    }

    #[test]
    fn shares_clocks_ages_counts_and_pixels_read_as_english() {
        assert_eq!(percent(0.0), "0%");
        assert_eq!(percent(42.4), "42%");
        assert_eq!(percent(99.5), "100%", "rounded");
        assert_eq!(percent(200.0), "200%");
        let clock_of = |ms: u64| clock(std::time::Duration::from_millis(ms));
        assert_eq!(clock_of(0), "0:00");
        assert_eq!(clock_of(1), "0:01", "never 0:00 while time is left");
        assert_eq!(clock_of(59_000), "0:59");
        assert_eq!(clock_of(59_001), "1:00");
        assert_eq!(clock_of(3_599_000), "59:59");
        assert_eq!(clock_of(3_600_000), "1:00:00");
        assert_eq!(clock_of(3_723_000), "1:02:03");
        for (seconds, want) in [
            (0, "just now"),
            (59, "just now"),
            (60, "1 min ago"),
            (119, "1 min ago"),
            (3599, "59 min ago"),
            (3600, "1 h ago"),
            (7200, "2 h ago"),
            (86_399, "23 h ago"),
            (86_400, "1 d ago"),
            (400 * 86_400, "400 d ago"),
        ] {
            assert_eq!(ago(seconds), want, "{seconds}");
            assert_eq!(ago_in(&locale(), seconds), want, "{seconds}");
        }
        for (locale, texts) in [
            (
                "de",
                ["gerade eben", "vor 5 Min.", "vor 2 Std.", "vor 3 T."],
            ),
            (
                "ru",
                ["только что", "5 мин назад", "2 ч назад", "3 дн. назад"],
            ),
        ] {
            let shown = [0, 5 * 60, 2 * 3600, 3 * 86_400].map(|seconds| ago_in(locale, seconds));
            assert_eq!(shown, texts);
        }
        assert_eq!(percent_fine(0.0), "0.0%");
        assert_eq!(percent_fine(0.44), "0.4%");
        assert_eq!(percent_fine(9.94), "9.9%");
        assert_eq!(percent_fine(9.95), "10%", "the boundary");
        assert_eq!(percent_fine(312.4), "312%");
        assert_eq!(ratio(21.0), "21.00:1");
        assert_eq!(ratio(4.4799), "4.48:1");
        assert_eq!(ratio(1.0), "1.00:1");
        for (seconds, want) in [
            (0, "now"),
            (59, "now"),
            (60, "1 m"),
            (3599, "59 m"),
            (3600, "1 h"),
            (86_399, "23 h"),
            (86_400, "1 d"),
            (6 * 86_400 + 86_399, "6 d"),
            (400 * 86_400, "400 d"),
        ] {
            assert_eq!(age(seconds), want, "{seconds}");
        }
        assert_eq!(minutes(5), "5m");
        assert_eq!(minutes(1440), "1440m");
        assert_eq!(count(0), "0");
        assert_eq!(count(1234), "1234");
        assert_eq!(pixels(800, 600), "800 × 600");
        assert_eq!(pixels(0, 0), "0 × 0");
    }

    #[test]
    fn plurals_pick_the_form_by_count_and_fall_back_to_english_rules() {
        let key = "timer.quick.with_others";
        let tooltip: [(&str, &dyn Display); 1] = [("tooltip", &"1:00 left")];
        assert_eq!(
            plural_in("en", key, 1, &tooltip),
            "1:00 left; 1 other timer running"
        );
        assert_eq!(
            plural_in("en", key, 0, &tooltip),
            "1:00 left; 0 other timers running"
        );
        assert_eq!(
            plural_in("en", key, 2, &tooltip),
            "1:00 left; 2 other timers running"
        );
        assert_eq!(category("lt", 21), "one");
        assert_eq!(
            plural_in("lt", key, 21, &tooltip),
            "1:00 left; 21 other timers running"
        );
        assert_eq!(
            plural_in("lt", key, 1, &tooltip),
            "1:00 left; 1 other timer running"
        );
        assert_eq!(plural_in("en", "no.such.plural", 3, &[]), "no.such.plural");
        assert_eq!(fallback_chain("es-419"), ["es-419", "es", "en"]);
        assert_eq!(fallback_chain("en"), ["en"]);
        assert_eq!(
            fallback_chain("zh-Hant-TW"),
            ["zh-Hant-TW", "zh-Hant", "zh", "en"]
        );
    }

    #[test]
    fn the_macros_read_the_current_locale_which_tests_leave_english() {
        assert_eq!(locale(), SOURCE);
        assert_eq!(crate::t!("timer.row.done"), "Done");
        let label = String::from("tea");
        assert_eq!(
            crate::t!("timer.quick.left_named", label = label, remaining = "0:30",),
            "“tea”, 0:30 left"
        );
        assert_eq!(crate::tn!("format.ago.minutes", 3), "3 min ago");
        assert_eq!(
            crate::tn!("timer.quick.with_others", 1, tooltip = "x"),
            "x; 1 other timer running"
        );
    }

    const OS_PLACEHOLDERS: [&str; 14] = [
        "os",
        "computer",
        "tray",
        "file_manager",
        "settings_app",
        "terminal",
        "cmd",
        "alt",
        "ctrl",
        "shift",
        "cmd_key",
        "alt_key",
        "ctrl_key",
        "shift_key",
    ];

    fn word_keys(os: &OsWords) -> [&'static str; 9] {
        [
            os.computer,
            os.tray,
            os.file_manager,
            os.settings_app,
            os.terminal,
            os.command,
            os.option,
            os.control,
            os.shift,
        ]
    }

    /// The texts that name an OS thing as they read on macOS before they took the OS's
    /// words, by language and key.
    fn macos_texts_before() -> BTreeMap<String, BTreeMap<String, String>> {
        serde_json::from_str(include_str!("i18n_macos_texts.json")).unwrap()
    }

    #[test]
    fn every_language_has_every_os_word_and_the_files_have_no_other() {
        let words: BTreeSet<&str> = [MACOS, LINUX, WINDOWS].iter().flat_map(word_keys).collect();
        for language in LANGUAGES {
            let own = messages(language.code);
            let defined: BTreeSet<&str> = own
                .keys()
                .map(String::as_str)
                .filter(|key| key.starts_with("os."))
                .collect();
            assert_eq!(defined, words, "{}", language.code);
            for key in word_keys(&MACOS).into_iter().skip(5) {
                assert_eq!(own[key], messages(SOURCE)[key], "{}: {key}", language.code);
            }
        }
        assert_eq!(messages("de")["os.keys.pc.ctrl"], "Strg");
    }

    #[test]
    fn every_text_that_names_an_os_thing_reads_on_macos_exactly_as_before_in_every_language() {
        let before = macos_texts_before();
        assert_eq!(before.len(), LANGUAGES.len());
        for language in LANGUAGES {
            let texts = &before[language.code];
            for (key, old) in texts {
                assert_eq!(
                    &text_for(language.code, &MACOS, key, &[]),
                    old,
                    "{}: {key}",
                    language.code
                );
            }
            assert_eq!(
                texts.keys().collect::<Vec<_>>(),
                before["en"].keys().collect::<Vec<_>>()
            );
        }
        for language in LANGUAGES {
            let texts = messages(language.code);
            for (key, text) in &texts {
                let base = without_os_part(key);
                let per_os = base != key;
                if per_os {
                    for part in [MACOS.texts, LINUX.texts] {
                        assert!(
                            texts.contains_key(&format!("{base}.{part}")),
                            "{}: {key}: {part}",
                            language.code
                        );
                    }
                }
                let takes_words = OS_PLACEHOLDERS
                    .iter()
                    .any(|name| text.contains(&format!("%{{{name}}}")));
                if (per_os || takes_words) && !key.starts_with("os.") {
                    assert!(
                        before["en"].contains_key(base),
                        "{}: {key} is not proved",
                        language.code
                    );
                }
            }
        }
    }

    #[test]
    fn each_spanish_names_the_macos_settings_app_its_own_way() {
        for (language, other) in [
            ("es-419", "Ajustes del Sistema"),
            ("es-ES", "Configuración del Sistema"),
        ] {
            for (key, text) in messages(language) {
                assert!(!text.contains(other), "{language}: {key}");
            }
        }
    }

    #[test]
    fn the_other_systems_read_their_own_words_and_no_word_of_macos() {
        let before = macos_texts_before();
        for os in [LINUX, WINDOWS] {
            for language in LANGUAGES {
                let mac_words: Vec<String> = word_keys(&MACOS)
                    .into_iter()
                    .filter(|key| *key != MACOS.terminal)
                    .map(|key| messages(language.code)[key].clone())
                    .chain(["macOS", "Mac", "Dock", "Finder"].map(String::from))
                    .collect();
                for key in before[language.code].keys() {
                    let text = text_for(language.code, &os, key, &[]);
                    for word in &mac_words {
                        assert!(!text.contains(word.as_str()), "{}: {key}: {text}", os.name);
                    }
                    for name in OS_PLACEHOLDERS {
                        assert!(!text.contains(&format!("%{{{name}}}")), "{key}: {text}");
                    }
                }
            }
        }
        let read = |locale, os: &OsWords, key| text_for(locale, os, key, &[]);
        let reveal = "settings.clipboard.reveal_config";
        assert_eq!(read("en", &MACOS, reveal), "Reveal in Finder");
        assert_eq!(read("en", &LINUX, reveal), "Reveal in Files");
        assert_eq!(read("en", &WINDOWS, reveal), "Reveal in File Explorer");
        assert_eq!(read("uk", &LINUX, reveal), "Показати в застосунку «Файли»");
        assert_eq!(read("en", &LINUX, "clipboard.entry.pin"), "Pin (Ctrl+P)");
        assert_eq!(
            read("de", &WINDOWS, "clipboard.entry.pin"),
            "Anheften (Strg+P)"
        );
        assert_eq!(
            read("en", &LINUX, "audio.row.slider"),
            "Volume (← → by 5, Shift by 1; ↑ ↓ select)"
        );
        assert_eq!(
            text_for("en", &LINUX, "ui.tabs.tooltip", &[("title", &"Clipboard")]),
            "Clipboard (Ctrl+⇥ next; drag to reorder, or Alt+Shift+← / Alt+Shift+→)"
        );
        assert_eq!(
            text_for(
                "fr-FR",
                &WINDOWS,
                "color.history.swatch_tooltip",
                &[("color", &"#fff")]
            ),
            "#fff — Clic\u{202f}: rendre actuelle · Alt-clic\u{202f}: comparer avec elle"
        );
        assert_eq!(
            read("en", &WINDOWS, "awake.quick.title"),
            "Keep the PC awake"
        );
        assert_eq!(
            read("uk", &LINUX, "awake.quick.title"),
            "Тримати комп’ютер активним"
        );
        assert_eq!(read("ja", &LINUX, "home.facts.os"), "Linux");
        assert_eq!(
            text_for(
                "de",
                &WINDOWS,
                "processes.reason.protected",
                &[("name", &"explorer")]
            ),
            "Windows braucht explorer; es wird nie von hier beendet."
        );
    }

    #[test]
    fn the_current_os_picks_the_texts_and_the_shortcut_glyphs() {
        let reveal = "settings.clipboard.reveal_config";
        assert_eq!(crate::t!(reveal), text_for(SOURCE, &words(), reveal, &[]));
        let mac = words().texts == MACOS.texts;
        assert_eq!(crate::t!(reveal) == "Reveal in Finder", mac);
        assert_eq!(primary_shortcut("1"), if mac { "⌘1" } else { "Ctrl+1" });
        assert_eq!(
            text_in("lt", reveal, &[]),
            text_in(SOURCE, reveal, &[]),
            "a language without a file reads the English form for its OS"
        );
        assert_eq!(
            text_in(SOURCE, "settings.clipboard", &[]),
            "settings.clipboard",
            "a group is no text"
        );
    }

    #[test]
    fn a_registry_text_reads_the_macos_form_on_macos_and_the_os_words_elsewhere() {
        let macos = "Open the menu-bar panel of the macOS Mac.";
        let others = "Open the %{tray} panel of the %{os} %{computer}.";
        assert_eq!(english_for(&MACOS, macos, others), macos);
        assert_eq!(
            english_for(&LINUX, macos, others),
            "Open the top bar panel of the Linux computer."
        );
        assert_eq!(
            english_for(&WINDOWS, macos, others),
            "Open the system tray panel of the Windows PC."
        );
        assert_eq!(english_for(&LINUX, macos, "No words."), "No words.");
        assert_eq!(english_for(&LINUX, macos, ""), "", "empty");
        let first = super::english(macos, others);
        assert_eq!(first, english_for(&words(), macos, others));
        assert!(
            std::ptr::eq(first, super::english(macos, others)),
            "filled once, then the same text"
        );
    }

    #[test]
    fn the_os_part_is_cut_only_as_a_whole_last_part() {
        assert_eq!(without_os_part("a.b.macos"), "a.b");
        assert_eq!(without_os_part("a.b.others"), "a.b");
        assert_eq!(without_os_part("a.bmacos"), "a.bmacos");
        assert_eq!(without_os_part("a.macos.b"), "a.macos.b");
        assert_eq!(without_os_part("macos"), "macos");
        assert_eq!(without_os_part("home.facts.os"), "home.facts.os");
    }

    fn english() -> BTreeMap<String, String> {
        map(&[
            ("a.title", "Title"),
            ("a.greet", "Hello, %{name}, from %{app}"),
            ("a.files.one", "%{count} file"),
            ("a.files.other", "%{count} files"),
        ])
    }

    #[test]
    fn a_complete_translation_has_no_problem_whatever_its_plural_forms() {
        let ukrainian = map(&[
            ("a.title", "Назва"),
            ("a.greet", "%{app} вітає, %{name}"),
            ("a.files.one", "%{count} файл"),
            ("a.files.few", "%{count} файли"),
            ("a.files.many", "%{count} файлів"),
            ("a.files.other", "%{count} файла"),
        ]);
        assert_eq!(check(&english(), "uk", &ukrainian), []);
        let japanese = map(&[
            ("a.title", "タイトル"),
            ("a.greet", "%{name}さん、%{app}より"),
            ("a.files.other", "%{count} 個のファイル"),
        ]);
        assert_eq!(check(&english(), "ja", &japanese), [], "only `other`");
        assert_eq!(check(&english(), "en", &english()), []);
    }

    #[test]
    fn a_missing_or_unknown_key_is_reported() {
        let german = map(&[
            ("a.greet", "Hallo, %{name}, von %{app}"),
            ("a.files.one", "%{count} Datei"),
            ("a.files.other", "%{count} Dateien"),
            ("a.extra", "Extra"),
        ]);
        assert_eq!(
            check(&english(), "de", &german),
            [
                Problem::MissingKey("a.title".into()),
                Problem::UnknownKey("a.extra".into()),
            ]
        );
        let empty = BTreeMap::new();
        assert_eq!(
            check(&english(), "de", &empty),
            [
                Problem::MissingKey("a.files".into()),
                Problem::MissingKey("a.greet".into()),
                Problem::MissingKey("a.title".into()),
            ],
            "a plural key without any form counts once"
        );
    }

    #[test]
    fn a_missing_plural_form_or_one_the_language_does_not_use_is_reported() {
        let russian = map(&[
            ("a.title", "Заголовок"),
            ("a.greet", "Привет, %{name}, от %{app}"),
            ("a.files.one", "%{count} файл"),
            ("a.files.many", "%{count} файлов"),
            ("a.files.other", "%{count} файла"),
        ]);
        assert_eq!(
            check(&english(), "ru", &russian),
            [Problem::MissingCategory {
                key: "a.files".into(),
                category: "few"
            }]
        );
        let japanese = map(&[
            ("a.title", "タイトル"),
            ("a.greet", "%{name} %{app}"),
            ("a.files.one", "%{count} 個"),
            ("a.files.other", "%{count} 個"),
        ]);
        assert_eq!(
            check(&english(), "ja", &japanese),
            [Problem::UnknownKey("a.files.one".into())]
        );
        let english_without_one = map(&[
            ("a.title", "Title"),
            ("a.greet", "Hello, %{name}, from %{app}"),
            ("a.files.other", "%{count} files"),
        ]);
        assert_eq!(
            check(&english(), "en", &english_without_one),
            [Problem::MissingCategory {
                key: "a.files".into(),
                category: "one"
            }],
            "English needs its own forms too"
        );
    }

    #[test]
    fn a_missing_or_unknown_placeholder_is_reported_also_in_each_plural_form() {
        let french = map(&[
            ("a.title", "Titre"),
            ("a.greet", "Bonjour, %{name}"),
            ("a.files.one", "un fichier"),
            ("a.files.many", "%{count} de fichiers"),
            ("a.files.other", "%{count} fichiers %{cuont}"),
        ]);
        assert_eq!(
            check(&english(), "fr-FR", &french),
            [
                Problem::MissingPlaceholder {
                    key: "a.files.one".into(),
                    name: "count".into()
                },
                Problem::UnknownPlaceholder {
                    key: "a.files.other".into(),
                    name: "cuont".into()
                },
                Problem::MissingPlaceholder {
                    key: "a.greet".into(),
                    name: "app".into()
                },
            ]
        );
    }

    #[test]
    fn placeholders_are_read_by_name_and_broken_ones_are_ignored() {
        let names = |text| placeholders(text).into_iter().collect::<Vec<_>>();
        assert_eq!(names("%{a} and %{b}, %{a}"), ["a", "b"]);
        assert_eq!(names("no placeholder, 100%"), Vec::<&str>::new());
        assert_eq!(names("%{open"), Vec::<&str>::new());
        assert_eq!(names("%{}"), [""]);
    }

    /// Every key the code (not its tests) looks up exists in English, and every English key is
    /// looked up.
    #[test]
    fn the_code_and_the_english_file_name_the_same_keys() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut used = BTreeSet::new();
        let mut dirs = vec![root.parent().unwrap().to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let is_dir = path.is_dir();
                if !is_scanned(&path, is_dir) {
                    continue;
                }
                if is_dir {
                    dirs.push(path);
                } else {
                    let source = std::fs::read_to_string(&path).unwrap();
                    used.extend(keys_in(without_tests(&source)));
                }
            }
        }
        let english = messages(SOURCE);
        let plurals: BTreeSet<String> = english
            .keys()
            .filter_map(|key| key.strip_suffix(".other").map(String::from))
            .collect();
        let defined: BTreeSet<String> = english
            .keys()
            .map(|key| {
                key.rsplit_once('.')
                    .filter(|(base, _)| plurals.contains(*base))
                    .map_or(without_os_part(key).to_string(), |(base, _)| {
                        base.to_string()
                    })
            })
            .collect();
        let missing: Vec<_> = used.difference(&defined).collect();
        let made_from_ids = [
            "features.",
            "settings.specs.",
            "gpui_component.",
            "os.",
            "platform.limited.",
        ];
        let unused: Vec<_> = defined
            .difference(&used)
            .filter(|key| !made_from_ids.iter().any(|prefix| key.starts_with(prefix)))
            .collect();
        assert!(
            missing.is_empty(),
            "looked up but not in en.yml: {missing:?}"
        );
        assert!(
            unused.is_empty(),
            "in en.yml but never looked up: {unused:?}"
        );
    }

    /// Whether the scan reads file `path`, or enters it when `is_dir`: Rust files, but for those
    /// of tests and of the harnesses (`testing`), which may use made-up keys.
    fn is_scanned(path: &std::path::Path, is_dir: bool) -> bool {
        let name = path.file_name().unwrap_or_default();
        if is_dir {
            return name != "testing";
        }
        path.extension().is_some_and(|ext| ext == "rs")
            && name != "tests.rs"
            && name != "testing.rs"
    }

    #[test]
    fn the_files_of_tests_and_harnesses_are_left_out_of_the_scan() {
        for (path, is_dir, want) in [
            ("a_service/src/lib.rs", false, true),
            ("a_service/src/tests.rs", false, false),
            ("a_service/src/testing.rs", false, false),
            ("a_service/src/testing", true, false),
            ("a_service/src/read", true, true),
            ("a_service/src/testing_tools.rs", false, true),
            ("a_service/src/contests.rs", false, true),
            ("testing/src/lib.rs", false, true),
            ("a_service/src/phrases.tsv", false, false),
            ("a_service/src/testing", false, false),
        ] {
            assert_eq!(is_scanned(path.as_ref(), is_dir), want, "{path} {is_dir}");
        }
    }

    /// `source` up to its test module; tests may use made-up keys.
    fn without_tests(source: &str) -> &str {
        source
            .find("#[cfg(test)]\nmod tests {")
            .map_or(source, |end| &source[..end])
    }

    /// The literal keys of the `t!`, `tn!`, `key!`, `Label::key` and `Label::plural` calls in
    /// `source`.
    fn keys_in(source: &str) -> Vec<String> {
        let mut keys = Vec::new();
        for marker in ["t!(", "tn!(", "key!(", "Label::key(", "Label::plural("] {
            for (at, _) in source.match_indices(marker) {
                let before = source[..at].chars().next_back();
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let Some(rest) = source[at + marker.len()..].trim_start().strip_prefix('"') else {
                    continue;
                };
                if let Some(end) = rest.find('"') {
                    keys.push(rest[..end].to_string());
                }
            }
        }
        keys
    }

    #[test]
    fn the_test_module_is_left_out_of_the_scan() {
        let source = "t!(\"a\")\n#[cfg(test)]\nmod tests {\n t!(\"made.up\") }";
        assert_eq!(keys_in(without_tests(source)), ["a"]);
        assert_eq!(without_tests("t!(\"a\")"), "t!(\"a\")", "no test module");
    }

    #[test]
    fn keys_are_found_only_in_t_and_tn_calls() {
        let source = r#"t!("a.b") tn!("c.d", 2) format!("x") print!("y") crate::t!("e.f")
            t!(
                "g.h",
                x = 1
            ) t!(key) tn!(name, 2) title_key: toolcrab_ui::key!("i.j") Label::plural("k.l", 2)
            monkey!("no") Label::key("m.n")"#;
        assert_eq!(
            keys_in(source),
            ["a.b", "e.f", "g.h", "c.d", "i.j", "m.n", "k.l"]
        );
    }
}
