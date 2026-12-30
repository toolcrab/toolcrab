//! What windows have behind their content: `[general] window_background` (the kind) and
//! `window_opacity`, for every window. What is shown also depends on what the system offers and on
//! its Reduce Transparency and Increase Contrast, followed while the app runs
//! ([`toolcrab_ui::glass`]); the stored word stays as the user chose it. The defaults are
//! [`DEFAULT_BACKDROP`] and [`DEFAULT_OPACITY`].

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::App;
use serde_json::{Value, json};
use toolcrab_core::Settings;
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_platform::{Capabilities, Capability, DisplayNeeds, DisplayNeedsWatch};
use toolcrab_ui::glass::{
    self, Backdrop, DEFAULT_BACKDROP, DEFAULT_OPACITY, MAX_OPACITY, MIN_OPACITY, Solidifier, System,
};

use toolcrab_ui::{key, t};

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
            "How dense the window background is, from 60 to 100 percent, in steps of 5. The lower it is, the more shows through and the harder text is to read. A solid background ignores it.",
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

/// Why the kind changes nothing now, as a text's key; `None` while it works.
pub(crate) fn kind_locked(system: System) -> Option<&'static str> {
    system.solidifier().map(|setting| match setting {
        Solidifier::ReduceTransparency => {
            key!("settings.general.window_background.reduce_transparency")
        }
        Solidifier::IncreaseContrast => {
            key!("settings.general.window_background.increase_contrast")
        }
    })
}

/// Why the opacity changes nothing now with a background of `kind`.
pub(crate) fn opacity_locked(kind: Backdrop, system: System) -> Option<&'static str> {
    kind_locked(system).or_else(|| {
        (kind == Backdrop::Solid).then_some(key!("settings.general.window_opacity.solid"))
    })
}

/// Why the windows do not show `[section] key` as it is stored, as a text's key.
fn locked(section: &str, key: &str, cx: &App) -> Option<&'static str> {
    let system = System::now(cx);
    match (section, key) {
        (SECTION, KIND_KEY) => kind_locked(system),
        (SECTION, OPACITY_KEY) => {
            let (kind, _) = chosen(settings::get(cx));
            opacity_locked(system.nearest(kind), system)
        }
        _ => None,
    }
}

/// The answer's `note` for a change of `[section] key`, `saved` to the config file or not, with
/// the reason when the windows do not show the change.
pub(crate) fn with_reason(section: &str, key: &str, note: String, saved: bool, cx: &App) -> String {
    match locked(section, key, cx).map(|why| t!(why)) {
        None => note,
        Some(why) if saved => t!("settings.general.window_background.saved", reason = why),
        Some(why) => format!("{note} {why}"),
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
    let (sender, changes) = mpsc::unbounded();
    let watch = toolcrab_platform::watch_display_needs(Box::new(move || {
        let _ = sender.unbounded_send(());
    }));
    follow_system(watch, changes, cx);
}

/// Reads the system again at each of `changes` and keeps `watch`, their source, until they end.
/// A watch that failed is logged, unless this system has none.
fn follow_system(
    watch: anyhow::Result<Box<dyn DisplayNeedsWatch>>,
    mut changes: mpsc::UnboundedReceiver<()>,
    cx: &mut App,
) {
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

/// Gives the saved choice to every window; part of showing a theme ([`theme::reshow`]), which
/// strengthens the text colours for it.
pub(crate) fn show(cx: &mut App) {
    let (kind, opacity) = chosen(settings::get(cx));
    glass::set(kind, opacity, cx);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::rc::Rc;
    use toolcrab_core::testing::{capture_logs, logged_here};
    use toolcrab_platform::{Support, Unsupported};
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
            ("50", 60),
            ("55", 60),
            ("59", 60),
            ("60", 60),
            ("67", 65),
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
            let text = format!("[general]\nwindow_background = {word}\nwindow_opacity = 60");
            assert_eq!(read(&text), (DEFAULT_BACKDROP, 60), "{word}");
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

    #[cfg(target_os = "macos")]
    fn run(name: &str, args: Value, cx: &mut App) -> Result<Value, toolcrab_core::CommandError> {
        let command = toolcrab_core::Command {
            name: name.into(),
            args,
        };
        crate::settings_commands::dispatch(command, toolcrab_core::Caller::Mcp, cx)
    }

    #[cfg(target_os = "macos")]
    fn set(key: &str, value: Value, cx: &mut App) -> Result<Value, toolcrab_core::CommandError> {
        let key = format!("{SECTION}.{key}");
        run("settings.set", json!({ "key": key, "value": value }), cx)
    }

    #[cfg(target_os = "macos")]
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
                (json!(67), 65),
                (json!(68), 70),
                (json!("72"), 70),
                (json!(60), 60),
                (json!(61), 60),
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
            for refused in [50, 59, 101] {
                assert!(set(OPACITY_KEY, json!(refused), cx).is_err(), "{refused}");
                assert_eq!(chosen(settings::get(cx)).1, 100);
            }
        });
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn the_answer_to_a_set_says_what_keeps_the_windows_solid(cx: &mut gpui::TestAppContext) {
        let transparency = System {
            reduce_transparency: true,
            ..MAC
        };
        let contrast = System {
            increase_contrast: true,
            ..transparency
        };
        let dir = toolcrab_core::testing::TempDir::new("backdrop-answer");
        cx.update(|cx| {
            start(cx);
            let path = dir.join("config.toml");
            settings::store_at_for_test(cx, Settings::default(), Some(path));
            let note = |key: &str, value: Value, cx: &mut App| {
                let answer = set(key, value.clone(), cx).unwrap();
                assert_eq!(answer["value"], value);
                answer["note"].as_str().unwrap().to_owned()
            };
            let applied = "Saved and applied.";
            assert_eq!(note(KIND_KEY, json!("blur"), cx), applied);
            assert_eq!(note(OPACITY_KEY, json!(60), cx), applied);
            for (system, name) in [
                (transparency, "Reduce Transparency"),
                (contrast, "Increase Contrast"),
            ] {
                system_changed(system, cx);
                let why = format!(
                    "Saved. Off now: {name} is on in System Settings → Accessibility → Display, so windows stay solid."
                );
                assert_eq!(note(KIND_KEY, json!("glass"), cx), why);
                assert_eq!(note(OPACITY_KEY, json!(70), cx), why);
                assert_eq!(note("tab_order", json!([]), cx), applied);
            }
            system_changed(MAC, cx);
            assert_eq!(note(KIND_KEY, json!("solid"), cx), applied);
            let solid = note(OPACITY_KEY, json!(80), cx);
            assert!(solid.starts_with("Saved. Off now: a solid background"), "{solid}");
            assert_eq!(note(KIND_KEY, json!("glass"), cx), applied);
            assert_eq!(note(OPACITY_KEY, json!(80), cx), applied);

            system_changed(transparency, cx);
            let unsaved = with_reason(SECTION, KIND_KEY, "Not written.".into(), false, cx);
            assert!(unsaved.starts_with("Not written. Off now: Reduce"), "{unsaved}");
        });
    }

    #[test]
    fn only_the_opacity_is_held_to_a_step() {
        for (section, key) in [(SECTION, "other"), ("island", OPACITY_KEY)] {
            assert_eq!(stored(section, key, json!(57)), json!(57));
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

    /// Makes the app believe the opposite of what the system says; returns the truth.
    fn mistake_the_system(cx: &mut App) -> System {
        read_system(cx);
        let truth = System::now(cx);
        cx.set_global(System {
            translucent: !truth.translucent,
            glass: !truth.glass,
            reduce_transparency: !truth.reduce_transparency,
            increase_contrast: !truth.increase_contrast,
        });
        truth
    }

    /// The failures to follow the system this test's thread logged so far.
    fn failed_watches() -> Vec<String> {
        let mut lines = logged_here();
        lines.retain(|line| line.starts_with("cannot follow the system's display settings"));
        lines
    }

    /// Decision record: `docs/adr/0073-tests-on-every-system.md`.
    #[gpui::test]
    fn the_start_reads_the_system_and_tells_of_a_watch_that_failed(cx: &mut gpui::TestAppContext) {
        capture_logs();
        cx.update(|cx| {
            let truth = mistake_the_system(cx);
            let failed = toolcrab_platform::watch_display_needs(Box::new(|| {}))
                .is_err_and(|error| !toolcrab_platform::is_unsupported(&error));
            init(cx);
            assert_eq!(System::now(cx), truth);
            assert_eq!(failed_watches().len(), usize::from(failed));
        });
    }

    #[gpui::test]
    fn a_failed_watch_is_logged_but_not_one_the_system_does_not_have(
        cx: &mut gpui::TestAppContext,
    ) {
        capture_logs();
        cx.update(|cx| {
            follow_system(Err(Unsupported("watching").into()), mpsc::unbounded().1, cx);
            assert_eq!(failed_watches(), [""; 0]);
            follow_system(Err(anyhow::anyhow!("no centre")), mpsc::unbounded().1, cx);
            let line = "cannot follow the system's display settings: no centre";
            assert_eq!(failed_watches(), [line]);
        });
    }

    #[gpui::test]
    fn each_change_reads_the_system_again_while_the_watch_is_kept(cx: &mut gpui::TestAppContext) {
        struct Watch(
            #[expect(
                dead_code,
                reason = "held only for its strong count, which shows when the watch is dropped"
            )]
            Rc<()>,
        );
        impl DisplayNeedsWatch for Watch {}

        let held = Rc::new(());
        let (sender, changes) = mpsc::unbounded();
        let truth = cx.update(|cx| {
            let truth = mistake_the_system(cx);
            follow_system(Ok(Box::new(Watch(held.clone()))), changes, cx);
            truth
        });
        cx.run_until_parked();
        cx.update(|cx| assert_ne!(System::now(cx), truth, "nothing changed yet"));
        for _ in 0..2 {
            cx.update(mistake_the_system);
            sender.unbounded_send(()).unwrap();
            cx.run_until_parked();
            cx.update(|cx| assert_eq!(System::now(cx), truth));
            assert_eq!(Rc::strong_count(&held), 2, "the watch is kept");
        }
        drop(sender);
        cx.run_until_parked();
        assert_eq!(
            Rc::strong_count(&held),
            1,
            "the watch ends with its changes"
        );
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
            (look.translucent, look.alpha)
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
            store(OPACITY_KEY, 80.into(), cx);
            assert_eq!(shown(cx), (true, 0.8));
            store(OPACITY_KEY, 50.into(), cx);
            assert_eq!(shown(cx), (true, 0.6), "a file from when 50 was the lowest");
            store(KIND_KEY, "solid".into(), cx);
            assert_eq!(shown(cx), (false, 1.0));
        });
    }
}
