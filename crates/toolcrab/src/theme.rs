//! Maps the `ThemeMode` setting onto gpui-component's light / dark theme, and the
//! `[general] theme_light` / `theme_dark` names onto the theme each mode shows: one of the
//! bundled theme sets (`themes/`) or of the user's themes folder, watched while the app runs.
//! A user theme named like a bundled one replaces it. An empty, unknown or other-mode name
//! shows gpui-component's default theme for that mode; the saved name is kept.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use gpui::{App, SharedString, Subscription, Window, WindowAppearance};
use gpui_component::{Theme, ThemeConfig, ThemeMode as Mode, ThemeRegistry, ThemeSet};
use serde_json::json;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Settings, ThemeMode};

use crate::settings;

pub(crate) const SECTION: &str = "general";
pub(crate) const LIGHT_KEY: &str = "theme_light";
pub(crate) const DARK_KEY: &str = "theme_dark";

/// The bundled theme sets (gpui-component's `themes/` at v0.9.1), by file name.
pub const BUNDLED: [(&str, &str); 10] = [
    ("aurora.json", include_str!("../themes/aurora.json")),
    ("ayu.json", include_str!("../themes/ayu.json")),
    ("catppuccin.json", include_str!("../themes/catppuccin.json")),
    ("everforest.json", include_str!("../themes/everforest.json")),
    ("flexoki.json", include_str!("../themes/flexoki.json")),
    (
        "macos-classic.json",
        include_str!("../themes/macos-classic.json"),
    ),
    (
        "mellifluous.json",
        include_str!("../themes/mellifluous.json"),
    ),
    ("solarized.json", include_str!("../themes/solarized.json")),
    ("spaceduck.json", include_str!("../themes/spaceduck.json")),
    ("tokyonight.json", include_str!("../themes/tokyonight.json")),
];

/// A theme's name and mode.
pub type Listed = (SharedString, Mode);

/// The themes of the bundled sets that parse.
static BUNDLED_THEMES: LazyLock<Vec<Listed>> = LazyLock::new(|| {
    BUNDLED
        .iter()
        .filter_map(|(_, text)| serde_json::from_str::<ThemeSet>(text).ok())
        .flat_map(|set| set.themes)
        .map(|theme| (theme.name, theme.mode))
        .collect()
});

thread_local! {
    /// The themes the lists of the Settings window offer, besides the default ones.
    static INSTALLED: RefCell<Vec<Listed>> = RefCell::new(BUNDLED_THEMES.clone());
    /// The themes-folder problems logged last, so each is logged once until they change.
    static LOGGED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// The top-level `theme` for the settings registry; `settings::update` applies a change.
pub fn setting() -> SettingSpec {
    SettingSpec::new(
        "",
        "theme",
        "Theme",
        Kind::Enum(vec!["system", "light", "dark"]),
        json!(ThemeMode::default()),
        toolcrab_ui::i18n::english(
            "Light, dark, or follow the macOS appearance.",
            "Light, dark, or follow the %{os} appearance.",
        ),
    )
    .page("General")
}

/// `[general] theme_light` and `theme_dark` for the settings registry.
pub fn name_settings() -> [SettingSpec; 2] {
    let spec = |key, label, description| {
        SettingSpec::new(
            SECTION,
            key,
            label,
            Kind::Text { check: None },
            json!(""),
            description,
        )
        .page("General")
    };
    [
        spec(
            LIGHT_KEY,
            "Light theme",
            "The colour theme in light mode, by its name; empty for the default theme. An \
             unknown name shows the default theme.",
        ),
        spec(
            DARK_KEY,
            "Dark theme",
            "The colour theme in dark mode, by its name; empty for the default theme. An \
             unknown name shows the default theme.",
        ),
    ]
}

fn key(mode: Mode) -> &'static str {
    if mode.is_dark() { DARK_KEY } else { LIGHT_KEY }
}

/// The saved theme name for `mode`; missing or not text, `""` (the default theme).
pub fn chosen_of(settings: &Settings, mode: Mode) -> &str {
    settings
        .other
        .get(SECTION)
        .and_then(|section| section.get(key(mode)))
        .and_then(|value| value.as_str())
        .unwrap_or("")
}

/// The theme `chosen` names for the `mode` slot among `themes`; `None` (the default theme)
/// when it is empty, unknown or a theme of the other mode.
pub fn pick(
    chosen: &str,
    mode: Mode,
    themes: &HashMap<SharedString, Rc<ThemeConfig>>,
) -> Option<Rc<ThemeConfig>> {
    themes
        .get(chosen.trim())
        .filter(|theme| theme.mode == mode)
        .cloned()
}

/// What to show: the mode, and the theme of each slot (`None`: the default one).
#[derive(Debug, Clone)]
pub struct Decision {
    pub mode: Mode,
    pub light: Option<Rc<ThemeConfig>>,
    pub dark: Option<Rc<ThemeConfig>>,
}

/// The mode `settings` ask for while the system looks `system`, and the theme they choose for
/// each mode among `themes`.
pub fn decide(
    settings: &Settings,
    system: WindowAppearance,
    themes: &HashMap<SharedString, Rc<ThemeConfig>>,
) -> Decision {
    let mode = match settings.theme {
        ThemeMode::System => Mode::from(system),
        ThemeMode::Light => Mode::Light,
        ThemeMode::Dark => Mode::Dark,
    };
    Decision {
        mode,
        light: pick(chosen_of(settings, Mode::Light), Mode::Light, themes),
        dark: pick(chosen_of(settings, Mode::Dark), Mode::Dark, themes),
    }
}

/// The names the list for `mode` offers after its default entry: the themes of that mode in
/// `installed`, sorted by name (ignoring case), each once.
pub fn names(installed: &[Listed], mode: Mode) -> Vec<SharedString> {
    let mut names: Vec<SharedString> = installed
        .iter()
        .filter(|(_, of)| *of == mode)
        .map(|(name, _)| name.clone())
        .collect();
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));
    names.dedup();
    names
}

/// The names the Settings list for `mode` offers after "Default".
pub fn offered(mode: Mode) -> Vec<SharedString> {
    INSTALLED.with(|installed| names(&installed.borrow(), mode))
}

/// The user's themes folder, next to the config file; `None` when its place is unknown.
pub fn themes_dir(cx: &App) -> Option<PathBuf> {
    Some(settings::config_path(cx)?.parent()?.join("themes"))
}

/// One line per `.json` file in `dir` that cannot be read as a theme set; such a file is left
/// out of the lists. A missing folder has none.
pub fn problems(dir: &Path) -> Vec<String> {
    let mut lines: Vec<String> = json_files(dir)
        .into_iter()
        .filter_map(|path| {
            let problem = match std::fs::read_to_string(&path) {
                Ok(text) => serde_json::from_str::<ThemeSet>(&text).err()?.to_string(),
                Err(error) => error.to_string(),
            };
            Some(format!("skipped theme file {}: {problem}", path.display()))
        })
        .collect();
    lines.sort();
    lines
}

/// Makes the themes folder `dir`, the owner's only, when it is missing.
pub fn make_dir(dir: &Path) {
    if !dir.exists()
        && let Err(error) = toolcrab_platform::owner_only::create_dirs(dir)
    {
        log::warn!("cannot create {}: {error}", dir.display());
    }
}

/// The `.json` files in `dir`; none when it cannot be read.
fn json_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "json"))
        .collect()
}

/// Adds the themes of `dir`'s files to `registry`, as the watch's first read will; a file that
/// is no theme set is skipped (`problems` names it).
fn add_folder(registry: &mut ThemeRegistry, dir: &Path) {
    for path in json_files(dir) {
        if let Ok(text) = std::fs::read_to_string(&path) {
            _ = registry.load_themes_from_str(&text);
        }
    }
}

/// Adds the bundled sets to `registry`; a theme of that name already there is kept.
fn add_bundled(registry: &mut ThemeRegistry) {
    for (file, text) in BUNDLED {
        if let Err(error) = registry.load_themes_from_str(text) {
            log::error!("cannot read the bundled theme {file}: {error}");
        }
    }
}

fn lacks_bundled(registry: &ThemeRegistry) -> bool {
    BUNDLED_THEMES
        .iter()
        .any(|(name, _)| !registry.themes().contains_key(name))
}

/// Adds the themes of the user's themes folder (made when missing) and the bundled ones, and
/// shows the saved theme. Run once, after the settings are stored.
pub fn init(cx: &mut App) {
    let dir = themes_dir(cx);
    if let Some(dir) = &dir {
        make_dir(dir);
        // `watch` reads the folder only after the first window may have drawn; a saved user
        // theme shows from the start instead of the default flashing first.
        add_folder(ThemeRegistry::global_mut(cx), dir);
    }
    add_bundled(ThemeRegistry::global_mut(cx));
    cx.observe_global::<ThemeRegistry>(registry_changed)
        .detach();
    relist(cx);
    apply(cx);
}

/// Reads the user's themes folder again whenever a file in it changes. Run once, after `init`.
pub fn watch(cx: &mut App) {
    if let Some(dir) = themes_dir(cx)
        && let Err(error) = ThemeRegistry::watch_dir(dir, cx, |_| {})
    {
        log::warn!("cannot watch the themes folder: {error:#}");
    }
}

/// After the themes folder was read again: brings the bundled themes back (a reload keeps only
/// the folder's), logs the folder's new problems, renews the lists and shows the saved theme.
fn registry_changed(cx: &mut App) {
    if lacks_bundled(ThemeRegistry::global(cx)) {
        // Changing the registry calls this again, then with every bundled theme there.
        add_bundled(ThemeRegistry::global_mut(cx));
        return;
    }
    relist(cx);
    reshow(cx);
}

/// Shows the saved theme and window background again in every open window.
pub(crate) fn reshow(cx: &mut App) {
    show(cx.window_appearance(), cx);
    cx.refresh_windows();
}

/// Renews the lists from the registry and logs the themes folder's new problems.
fn relist(cx: &App) {
    let registry = ThemeRegistry::global(cx);
    let defaults: Vec<&SharedString> = registry
        .default_themes()
        .values()
        .map(|theme| &theme.name)
        .collect();
    let listed: Vec<Listed> = registry
        .themes()
        .values()
        .filter(|theme| !defaults.contains(&&theme.name))
        .map(|theme| (theme.name.clone(), theme.mode))
        .collect();
    INSTALLED.with(|installed| *installed.borrow_mut() = listed);
    let lines = themes_dir(cx).map(|dir| problems(&dir)).unwrap_or_default();
    LOGGED.with(|logged| {
        let mut logged = logged.borrow_mut();
        if *logged != lines {
            for line in &lines {
                log::warn!("{line}");
            }
            *logged = lines;
        }
    });
}

/// Applies the saved theme settings to every open window. For `System`, uses the current
/// system appearance.
pub fn apply(cx: &mut App) {
    // The app-wide appearance also colours the native title bar, so it matches the theme.
    let forced = match settings::get(cx).theme {
        ThemeMode::System => None,
        ThemeMode::Light => Some(WindowAppearance::Light),
        ThemeMode::Dark => Some(WindowAppearance::Dark),
    };
    cx.set_window_appearance(forced);
    show(cx.window_appearance(), cx);
}

/// Puts the chosen light and dark themes (or the defaults) in gpui-component's slots and
/// switches to the mode the settings give while the system looks `system`.
fn show(system: WindowAppearance, cx: &mut App) {
    let registry = ThemeRegistry::global(cx);
    let decision = decide(settings::get(cx), system, registry.themes());
    let light = decision
        .light
        .unwrap_or_else(|| registry.default_light_theme().clone());
    let dark = decision
        .dark
        .unwrap_or_else(|| registry.default_dark_theme().clone());
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
    Theme::change(decision.mode, None, cx);
    crate::backdrop::show(cx);
    toolcrab_ui::glass::apply_theme(cx);
    toolcrab_ui::tooltip::apply_theme(cx);
}

/// Keeps the theme in step with system light / dark changes while the setting is `System`.
/// Every window calls this once when it opens and keeps the subscription.
pub fn follow_system(window: &mut Window, cx: &mut App) -> Subscription {
    // The system may have switched while no window was open to observe it.
    if settings::get(cx).theme == ThemeMode::System {
        show(window.appearance(), cx);
    }
    window.observe_window_appearance(|window, cx| {
        if settings::get(cx).theme == ThemeMode::System {
            show(window.appearance(), cx);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Hsla, Rgba};
    use toolcrab_color::service::color::{Rgb, contrast};
    use toolcrab_ui::tooltip::surface;

    fn hex(value: u32) -> Hsla {
        Rgba {
            r: ((value >> 16) & 0xff) as f32 / 255.0,
            g: ((value >> 8) & 0xff) as f32 / 255.0,
            b: (value & 0xff) as f32 / 255.0,
            a: 1.0,
        }
        .into()
    }

    fn rgb(color: Hsla) -> Rgb {
        let Rgba { r, g, b, .. } = color.to_rgb();
        let byte = |v: f32| (v * 255.0).round() as u8;
        Rgb::new(byte(r), byte(g), byte(b))
    }

    /// gpui-component's default themes (Tailwind neutral): window background, text, border.
    const LIGHT: (u32, u32, u32) = (0xffffff, 0x0a0a0a, 0xe5e5e5);
    const DARK: (u32, u32, u32) = (0x0a0a0a, 0xfafafa, 0x262626);
    /// The island's shell is always black; its content card is the theme background.
    const ISLAND: u32 = 0x000000;

    #[test]
    fn the_tooltip_stands_out_from_every_surface_and_its_text_stays_readable() {
        for (dark, (background, text, border)) in [(false, LIGHT), (true, DARK)] {
            let tooltip = surface(hex(background), dark);
            let (tooltip_rgb, text_rgb) = (rgb(tooltip), rgb(hex(text)));
            assert!(
                contrast(text_rgb, tooltip_rgb) >= 4.5,
                "AA text, dark {dark}"
            );
            let window = contrast(tooltip_rgb, rgb(hex(background)));
            assert!(
                window >= 1.08,
                "differs from the window: {window:.2}, dark {dark}"
            );
            if dark {
                assert!(tooltip.l > hex(background).l, "lighter in the dark theme");
            } else {
                assert!(
                    tooltip.l < hex(background).l,
                    "a shade darker in the light theme"
                );
            }
            let border_l = hex(border).l;
            let (low, high) = if dark {
                (hex(background).l, tooltip.l)
            } else {
                (tooltip.l, hex(background).l)
            };
            assert!(
                border_l < low.max(high) && (border_l - tooltip.l).abs() > 0.05,
                "the border is a visible edge, dark {dark}"
            );
            assert!(
                contrast(tooltip_rgb, rgb(hex(ISLAND))) >= 1.5,
                "over the island shell"
            );
        }
    }

    #[test]
    fn the_surface_stays_in_range_for_extreme_backgrounds() {
        assert_eq!(
            surface(hex(0xffffff), true).l,
            1.0,
            "a white dark theme cannot go lighter"
        );
        assert_eq!(
            surface(hex(0x000000), false).l,
            0.0,
            "a black light theme stays black"
        );
        let tinted = surface(hex(0x1e3a5f), true);
        assert_eq!(
            (tinted.h, tinted.s),
            (hex(0x1e3a5f).h, hex(0x1e3a5f).s),
            "keeps the hue"
        );
    }

    fn bundled_map() -> HashMap<SharedString, Rc<ThemeConfig>> {
        BUNDLED
            .iter()
            .flat_map(|(_, text)| serde_json::from_str::<ThemeSet>(text).unwrap().themes)
            .map(|theme| (theme.name.clone(), Rc::new(theme)))
            .collect()
    }

    fn with_names(light: &str, dark: &str) -> Settings {
        let mut settings = Settings::default();
        let [light_spec, dark_spec] = name_settings();
        toolcrab_core::setting::write(&mut settings, &light_spec, &json!(light)).unwrap();
        toolcrab_core::setting::write(&mut settings, &dark_spec, &json!(dark)).unwrap();
        settings
    }

    fn name_of(theme: &Option<Rc<ThemeConfig>>) -> Option<&str> {
        theme.as_ref().map(|theme| theme.name.as_ref())
    }

    #[test]
    fn every_bundled_file_parses_and_all_ten_sets_are_there() {
        let mut sets = Vec::new();
        for (file, text) in BUNDLED {
            let set = serde_json::from_str::<ThemeSet>(text)
                .unwrap_or_else(|error| panic!("{file}: {error}"));
            assert!(!set.themes.is_empty(), "{file} has themes");
            sets.push(set.name.to_string());
        }
        assert_eq!(
            sets,
            [
                "Aurora",
                "Ayu",
                "Catppuccin",
                "Everforest",
                "Flexoki",
                "macOS Classic",
                "Mellifluous",
                "Solarized",
                "Spaceduck",
                "Tokyo",
            ]
        );
        let count: usize = BUNDLED
            .iter()
            .map(|(_, text)| serde_json::from_str::<ThemeSet>(text).unwrap().themes.len())
            .sum();
        assert_eq!(BUNDLED_THEMES.len(), count, "every bundled theme is listed");
    }

    #[test]
    fn each_list_has_only_its_mode_sorted_by_name_and_once() {
        let themes = bundled_map();
        let light = names(&BUNDLED_THEMES, Mode::Light);
        let dark = names(&BUNDLED_THEMES, Mode::Dark);
        assert_eq!(
            light,
            [
                "Aurora Light",
                "Ayu Light",
                "Catppuccin Latte",
                "Everforest Light",
                "Flexoki Light",
                "macOS Classic Light",
                "Mellifluous Light",
                "Solarized Light",
            ]
        );
        assert_eq!(
            dark,
            [
                "Ayu Dark",
                "Catppuccin Frappe",
                "Catppuccin Macchiato",
                "Catppuccin Mocha",
                "Everforest Dark",
                "Flexoki Dark",
                "macOS Classic Dark",
                "Mellifluous Dark",
                "Solarized Dark",
                "Spaceduck",
                "Tokyo Moon",
                "Tokyo Night",
                "Tokyo Storm",
            ]
        );
        assert!(light.iter().all(|name| !themes[name].mode.is_dark()));
        assert!(dark.iter().all(|name| themes[name].mode.is_dark()));
        assert_eq!(light.len() + dark.len(), BUNDLED_THEMES.len());

        let twice = [
            ("b".into(), Mode::Light),
            ("B".into(), Mode::Light),
            ("a".into(), Mode::Light),
            ("b".into(), Mode::Light),
            ("c".into(), Mode::Dark),
        ];
        assert_eq!(names(&twice, Mode::Light), ["a", "B", "b"]);
        assert_eq!(names(&twice, Mode::Dark), ["c"]);
        assert!(names(&[], Mode::Dark).is_empty());
    }

    #[test]
    fn a_name_picks_its_theme_and_anything_else_the_default() {
        let themes = bundled_map();
        assert_eq!(
            name_of(&pick("Flexoki Light", Mode::Light, &themes)),
            Some("Flexoki Light")
        );
        assert_eq!(
            name_of(&pick("  Tokyo Night ", Mode::Dark, &themes)),
            Some("Tokyo Night"),
            "spaces around the name do not count"
        );
        assert_eq!(name_of(&pick("", Mode::Light, &themes)), None, "empty");
        assert_eq!(name_of(&pick("   ", Mode::Dark, &themes)), None, "blank");
        assert_eq!(name_of(&pick("No Such", Mode::Dark, &themes)), None);
        assert_eq!(
            name_of(&pick("flexoki light", Mode::Light, &themes)),
            None,
            "names are case-sensitive"
        );
        assert_eq!(
            name_of(&pick("Tokyo Night", Mode::Light, &themes)),
            None,
            "a dark theme never fills the light slot"
        );
        assert_eq!(
            name_of(&pick("Aurora Light", Mode::Dark, &themes)),
            None,
            "a light theme never fills the dark slot"
        );
        assert_eq!(
            name_of(&pick("Flexoki Light", Mode::Light, &HashMap::new())),
            None,
            "a theme that is gone gives the default"
        );
    }

    #[test]
    fn the_setting_and_the_system_appearance_pick_the_slot() {
        let themes = bundled_map();
        let mut settings = with_names("Ayu Light", "Ayu Dark");
        let cases = [
            (ThemeMode::System, WindowAppearance::Light, Mode::Light),
            (
                ThemeMode::System,
                WindowAppearance::VibrantLight,
                Mode::Light,
            ),
            (ThemeMode::System, WindowAppearance::Dark, Mode::Dark),
            (ThemeMode::System, WindowAppearance::VibrantDark, Mode::Dark),
            (ThemeMode::Light, WindowAppearance::Dark, Mode::Light),
            (ThemeMode::Dark, WindowAppearance::Light, Mode::Dark),
        ];
        for (setting, system, mode) in cases {
            settings.theme = setting;
            let decision = decide(&settings, system, &themes);
            assert_eq!(decision.mode, mode, "{setting:?} on {system:?}");
            assert_eq!(name_of(&decision.light), Some("Ayu Light"));
            assert_eq!(name_of(&decision.dark), Some("Ayu Dark"));
        }

        let decision = decide(&with_names("", "Gone"), WindowAppearance::Dark, &themes);
        assert_eq!(decision.mode, Mode::Dark);
        assert_eq!(
            (name_of(&decision.light), name_of(&decision.dark)),
            (None, None)
        );
        let swapped = decide(
            &with_names("Ayu Dark", "Ayu Light"),
            WindowAppearance::Light,
            &themes,
        );
        assert_eq!(
            (name_of(&swapped.light), name_of(&swapped.dark)),
            (None, None),
            "names in the wrong slot give the defaults"
        );
        let defaults = decide(&Settings::default(), WindowAppearance::Light, &themes);
        assert_eq!(
            (name_of(&defaults.light), name_of(&defaults.dark)),
            (None, None)
        );
    }

    #[test]
    fn a_user_theme_wins_over_the_bundled_one_of_its_name() {
        let user = r##"{"name": "Mine", "themes": [
            {"name": "Ayu Light", "mode": "light", "radius": 13, "colors": {}},
            {"name": "Only Mine", "mode": "dark", "colors": {}}
        ]}"##;
        let mut registry = ThemeRegistry::default();
        assert!(lacks_bundled(&registry));
        registry.load_themes_from_str(user).unwrap();
        add_bundled(&mut registry);
        assert!(!lacks_bundled(&registry));
        let themes = registry.themes();
        assert_eq!(themes["Ayu Light"].radius, Some(13), "the user's file wins");
        assert_eq!(
            themes["Ayu Dark"].mode,
            Mode::Dark,
            "the rest of the set stays"
        );
        assert!(themes.contains_key("Only Mine"));
        assert_eq!(themes.len(), BUNDLED_THEMES.len() + 1);

        add_bundled(&mut registry);
        assert_eq!(
            registry.themes()["Ayu Light"].radius,
            Some(13),
            "adding again keeps it"
        );
    }

    #[test]
    fn a_broken_theme_file_is_reported_once_per_file_and_never_panics() {
        let dir = toolcrab_core::testing::TempDir::new("theme-files");
        let good = r#"{"name": "Good", "themes": [{"name": "G", "mode": "dark"}]}"#;
        std::fs::write(dir.join("good.json"), good).unwrap();
        std::fs::write(dir.join("broken.json"), "{ not json").unwrap();
        std::fs::write(dir.join("shape.json"), r#"{"name": 1}"#).unwrap();
        std::fs::write(dir.join("empty.json"), "").unwrap();
        std::fs::write(dir.join("binary.json"), [0xff, 0xfe, 0x00]).unwrap();
        std::fs::write(dir.join("notes.txt"), "{ not json").unwrap();
        std::fs::create_dir(dir.join("folder.json")).unwrap();

        let lines = problems(&dir);
        let files: Vec<&str> = ["binary.json", "broken.json", "empty.json", "shape.json"].into();
        assert_eq!(lines.len(), files.len(), "{lines:?}");
        for (line, file) in lines.iter().zip(files) {
            assert!(line.starts_with("skipped theme file "), "{line}");
            assert!(line.contains(file), "{line} names {file}");
            assert!(!line.contains('\n'), "one line: {line}");
        }
        assert_eq!(
            problems(&dir),
            lines,
            "the same problems give the same lines"
        );
        assert!(problems(&dir.join("missing")).is_empty());

        let mut registry = ThemeRegistry::default();
        add_bundled(&mut registry);
        assert!(registry.load_themes_from_str("{ not json").is_err());
        assert_eq!(
            registry.themes().len(),
            BUNDLED_THEMES.len(),
            "nothing was added"
        );
    }

    #[test]
    fn the_theme_names_round_trip_through_the_config_file() {
        let dir = toolcrab_core::testing::TempDir::new("theme-names");
        let path = dir.join("config.toml");
        let saved = with_names("Flexoki Light", "No Such Theme");
        saved.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(chosen_of(&loaded, Mode::Light), "Flexoki Light");
        assert_eq!(
            chosen_of(&loaded, Mode::Dark),
            "No Such Theme",
            "an unknown name is kept"
        );

        assert_eq!(chosen_of(&Settings::default(), Mode::Light), "");
        assert_eq!(chosen_of(&Settings::default(), Mode::Dark), "");
        std::fs::write(&path, "[general]\ntheme_light = 3\n").unwrap();
        let odd = Settings::load(&path).unwrap();
        assert_eq!(chosen_of(&odd, Mode::Light), "", "not text: the default");
        let [light, dark] = name_settings();
        assert_eq!(
            (light.name(), dark.name()),
            ("general.theme_light".into(), "general.theme_dark".into())
        );
        assert_eq!(
            (light.default.clone(), dark.default.clone()),
            (json!(""), json!(""))
        );
    }
}
