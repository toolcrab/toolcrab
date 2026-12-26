//! What windows have behind their content: `[general] window_background` (the kind) and
//! `window_opacity`, for every window. What is shown also depends on what the system offers and
//! on its Reduce Transparency and Increase Contrast, followed while the app runs
//! (`toolcrab_ui::glass`); the stored word stays as the user chose it. The defaults are
//! `toolcrab_ui::glass::DEFAULT_BACKDROP` and `DEFAULT_OPACITY`.

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::App;
use serde_json::{Value, json};
use toolcrab_core::Settings;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_platform::{Capabilities, Capability, DisplayNeeds};
use toolcrab_ui::glass::{
    self, Backdrop, DEFAULT_BACKDROP, DEFAULT_OPACITY, MAX_OPACITY, MIN_OPACITY, System,
};

use crate::{settings, theme};

pub(crate) const SECTION: &str = "general";
pub(crate) const KIND_KEY: &str = "window_background";
pub(crate) const OPACITY_KEY: &str = "window_opacity";

/// `[general] window_background` and `window_opacity` for the settings registry.
pub fn settings() -> [SettingSpec; 2] {
    [
        SettingSpec::new(
            SECTION,
            KIND_KEY,
            "Window background",
            Kind::Enum(Backdrop::ALL.map(Backdrop::as_config).to_vec()),
            json!(DEFAULT_BACKDROP.as_config()),
            "What is behind the content of Toolcrab's windows. Solid: a plain colour. Transparent: you see what is behind the window. Blur: the same, but blurred. Glass: frosted glass, on macOS 26 and later (blur before that).",
        )
        .page("General"),
        SettingSpec::new(
            SECTION,
            OPACITY_KEY,
            "Background opacity",
            Kind::Integer {
                min: MIN_OPACITY.into(),
                max: MAX_OPACITY.into(),
            },
            json!(DEFAULT_OPACITY),
            "How dense the window background is, from 40 to 100 percent, in steps of 5. The lower it is, the more shows through and the harder text is to read. A solid background ignores it.",
        )
        .page("General"),
    ]
}

/// The saved kind and opacity; one that is missing or does not fit is its default.
pub fn chosen(settings: &Settings) -> (Backdrop, u8) {
    let value = |key| settings.other.get(SECTION)?.get(key);
    let kind = value(KIND_KEY)
        .and_then(|value| value.as_str())
        .and_then(Backdrop::parse)
        .unwrap_or(DEFAULT_BACKDROP);
    let opacity = value(OPACITY_KEY)
        .and_then(|value| value.as_integer())
        .map_or(DEFAULT_OPACITY, glass::held_opacity);
    (kind, opacity)
}

/// `value` for `[section] key` as it is stored: an opacity between two steps is the one the
/// windows show for it, so the file and the windows agree.
pub(crate) fn stored(section: &str, key: &str, value: Value) -> Value {
    match value.as_i64() {
        Some(percent) if (section, key) == (SECTION, OPACITY_KEY) => {
            json!(glass::held_opacity(percent))
        }
        _ => value,
    }
}

fn system(capabilities: &Capabilities, has_glass: bool, needs: DisplayNeeds) -> System {
    System {
        translucent: capabilities.offers(Some(Capability::Translucency)),
        glass: has_glass,
        reduce_transparency: needs.reduce_transparency,
        increase_contrast: needs.increase_contrast,
    }
}

/// Reads what the system offers and asks for, and follows its changes. Run once, before the
/// theme is first shown.
pub fn init(cx: &mut App) {
    read_system(cx);
    let (sender, mut changes) = mpsc::unbounded();
    let watch = toolcrab_platform::watch_display_needs(Box::new(move || {
        let _ = sender.unbounded_send(());
    }));
    let watch = match watch {
        Ok(watch) => watch,
        Err(error) => {
            if !toolcrab_platform::is_unsupported(&error) {
                log::warn!("cannot follow the system's display settings: {error:#}");
            }
            return;
        }
    };
    cx.spawn(async move |cx| {
        let _watch = watch;
        while changes.next().await.is_some() {
            cx.update(read_system);
        }
    })
    .detach();
}

fn read_system(cx: &mut App) {
    let now = system(
        &toolcrab_platform::capabilities(),
        toolcrab_platform::glass_available(),
        toolcrab_platform::display_needs(),
    );
    system_changed(now, cx);
}

/// Shows the windows as `now` allows, when it differs from what was known.
pub(crate) fn system_changed(now: System, cx: &mut App) {
    if System::now(cx) == now {
        return;
    }
    cx.set_global(now);
    if settings::ready(cx) {
        theme::reshow(cx);
    }
}

/// Gives the saved choice to every window; part of showing a theme (`theme::reshow`), which
/// strengthens the text colours for it.
pub(crate) fn show(cx: &mut App) {
    let (kind, opacity) = chosen(settings::get(cx));
    glass::set(kind, opacity, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_platform::Support;
    use toolcrab_ui::glass::Place;

    fn read(text: &str) -> (Backdrop, u8) {
        chosen(&toml::from_str(text).unwrap())
    }

    #[test]
    fn a_choice_is_read_and_one_that_does_not_fit_is_its_default_alone() {
        let default = (DEFAULT_BACKDROP, DEFAULT_OPACITY);
        assert_eq!(chosen(&Settings::default()), default);
        for kind in Backdrop::ALL {
            let text = format!("[general]\nwindow_background = \"{}\"", kind.as_config());
            assert_eq!(read(&text), (kind, DEFAULT_OPACITY));
        }
        for (value, opacity) in [
            ("39", 40),
            ("40", 40),
            ("47", 45),
            ("60", 60),
            ("100", 100),
            ("101", 100),
            ("\"60\"", DEFAULT_OPACITY),
            ("60.0", DEFAULT_OPACITY),
            ("true", DEFAULT_OPACITY),
        ] {
            let text =
                format!("[general]\nwindow_background = \"solid\"\nwindow_opacity = {value}");
            assert_eq!(read(&text), (Backdrop::Solid, opacity), "{value}");
        }
        for word in ["\"acrylic\"", "\"\"", "3"] {
            let text = format!("[general]\nwindow_background = {word}\nwindow_opacity = 50");
            assert_eq!(read(&text), (DEFAULT_BACKDROP, 50), "{word}");
        }
    }

    #[test]
    fn the_system_offers_what_its_capability_and_its_glass_say() {
        let needs = DisplayNeeds {
            reduce_transparency: true,
            increase_contrast: false,
        };
        let without = Capabilities::ALL.with(Capability::Translucency, Support::Absent);
        for (capabilities, translucent) in [(Capabilities::ALL, true), (without, false)] {
            for glass in [true, false] {
                let read = system(&capabilities, glass, needs);
                assert_eq!((read.translucent, read.glass), (translucent, glass));
                assert!(read.reduce_transparency && !read.increase_contrast);
            }
        }
        let contrast = DisplayNeeds {
            reduce_transparency: false,
            increase_contrast: true,
        };
        let read = system(&Capabilities::ALL, true, contrast);
        assert!(!read.reduce_transparency && read.increase_contrast);
    }

    pub(crate) const MAC: System = System {
        translucent: true,
        glass: true,
        reduce_transparency: false,
        increase_contrast: false,
    };

    fn run(name: &str, args: Value, cx: &mut App) -> Result<Value, toolcrab_core::CommandError> {
        let command = toolcrab_core::Command {
            name: name.into(),
            args,
        };
        crate::settings_commands::dispatch(command, toolcrab_core::Caller::Mcp, cx)
    }

    fn set(key: &str, value: Value, cx: &mut App) -> Result<Value, toolcrab_core::CommandError> {
        let key = format!("{SECTION}.{key}");
        run("settings.set", json!({ "key": key, "value": value }), cx)
    }

    fn start(cx: &mut App) {
        gpui_component::init(cx);
        settings::store_for_test(cx, Settings::default());
        cx.set_global(crate::Features(toolcrab_core::Registry::default()));
        system_changed(MAC, cx);
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn an_opacity_between_steps_is_stored_as_the_windows_show_it(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            start(cx);
            for (given, held) in [
                (json!(47), 45),
                (json!(48), 50),
                (json!("62"), 60),
                (json!(40), 40),
                (json!(41), 40),
                (json!(99), 100),
                (json!(100), 100),
            ] {
                let answer = set(OPACITY_KEY, given.clone(), cx).unwrap();
                assert_eq!(answer["value"], json!(held), "{given}");
                let key = json!({ "key": "general.window_opacity" });
                assert_eq!(run("settings.get", key, cx).unwrap()["value"], json!(held));
                let alpha = f32::from(held as u8) / 100.0;
                assert_eq!(glass::look(Place::Main, cx).alpha, alpha, "{given}");
            }
            for refused in [39, 101] {
                assert!(set(OPACITY_KEY, json!(refused), cx).is_err(), "{refused}");
                assert_eq!(chosen(settings::get(cx)).1, 100);
            }
        });
    }

    #[test]
    fn only_the_opacity_is_held_to_a_step() {
        for (section, key) in [(SECTION, "other"), ("island", OPACITY_KEY)] {
            assert_eq!(stored(section, key, json!(47)), json!(47));
        }
        assert_eq!(stored(SECTION, KIND_KEY, json!("blur")), json!("blur"));
    }

    #[gpui::test]
    fn the_system_is_known_before_the_settings_are(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            read_system(cx);
            assert_eq!(System::now(cx).translucent, cfg!(target_os = "macos"));
            assert_eq!(System::now(cx).glass, toolcrab_platform::glass_available());
        });
    }

    #[gpui::test]
    fn a_change_of_a_setting_or_of_the_system_shows_at_once_and_keeps_the_stored_word(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = |key: &str, value: toml::Value, cx: &mut App| {
            settings::update(cx, |settings| settings.set_key(SECTION, key, value));
            crate::settings_commands::live(SECTION, key).unwrap()(cx);
        };
        let shown = |cx: &App| {
            let look = glass::look(Place::Main, cx);
            (look.glass, look.alpha)
        };
        cx.update(|cx| {
            gpui_component::init(cx);
            settings::store_for_test(cx, Settings::default());
            theme::reshow(cx);
            assert_eq!(shown(cx), (false, 1.0), "no system known: solid");
            system_changed(MAC, cx);
            let muted = |cx: &App| gpui_component::Theme::global(cx).muted_foreground;
            let default = f32::from(DEFAULT_OPACITY) / 100.0;
            assert_eq!(shown(cx), (true, default));
            store(OPACITY_KEY, 60.into(), cx);
            assert_eq!(shown(cx), (true, 0.6));
            let strong = muted(cx);
            store(KIND_KEY, "glass".into(), cx);
            assert_eq!(shown(cx), (true, 0.6));

            system_changed(
                System {
                    reduce_transparency: true,
                    ..MAC
                },
                cx,
            );
            assert_eq!(shown(cx), (false, 1.0));
            assert_ne!(muted(cx), strong, "the theme's own colour is back");
            assert_eq!(chosen(settings::get(cx)), (Backdrop::Glass, 60));
            system_changed(MAC, cx);
            assert_eq!(shown(cx), (true, 0.6));
            assert_eq!(muted(cx), strong);
            store(KIND_KEY, "solid".into(), cx);
            assert_eq!(shown(cx), (false, 1.0));
        });
    }
}
