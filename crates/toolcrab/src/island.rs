//! Runs the island window while the island feature runs, and gives it the sections of the
//! other running features (the island crate knows none of them).

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{App, Global, Subscription};
use toolcrab_core::Settings;
use toolcrab_core::notice::Notifier;
use toolcrab_island::ui::{BuildSections, CaptureHidden, Island, OpenSettings};
use toolcrab_island::{ID, IslandSettings, default_enabled, shown_sections, toggle_section};
use toolcrab_ui::{Presentation, QuickShape};

use crate::capture::{self, CaptureMode};
use crate::settings_window::SettingsPage;
use crate::{Features, main_window, popover, quick, settings, theme, widgets};

/// The open island window, if the feature runs, and what keeps its quick strip current.
struct IslandUi(Option<Island>, Vec<Subscription>);

impl Global for IslandUi {}

/// Where the features post closed-island notices and activities.
pub struct Notices(pub Notifier);

impl Global for Notices {}

/// Whether `[island]` lets a notice of `kind` show. Unknown kinds (the debug notice) show.
pub fn allows_notice(kind: &str, settings: &IslandSettings) -> bool {
    match kind {
        toolcrab_clipboard::service::COPIED_NOTICE => settings.notify_copy,
        toolcrab_audio::service::VOLUME_NOTICE | toolcrab_audio::service::OUTPUT_NOTICE => {
            settings.notify_volume
        }
        _ => true,
    }
}

/// Whether the island is hidden from capture under `mode` while it draws section `drawn`
/// (`None`: closed, peeking or empty). Its quick strip, widget panel and ears never show
/// clipboard entries; the clipboard section holds the cards and the password card.
fn capture_hidden(mode: CaptureMode, drawn: Option<&str>) -> bool {
    mode.hides(capture::shows_clipboard(drawn))
}

/// Whether feature `id` should run: as the config says; the island, when the config does not
/// say, only on a screen with a notch.
pub fn feature_enabled(settings: &Settings, id: &str, has_notch: bool) -> bool {
    if id == ID {
        return settings
            .features
            .get(id)
            .copied()
            .unwrap_or_else(|| default_enabled(has_notch));
    }
    settings.feature_enabled(id)
}

/// True when the primary screen has a notch now. Main thread only.
pub fn has_notch() -> bool {
    toolcrab_platform::top_of_screen().is_some_and(|top| top.notch.is_some())
}

/// The `[island]` section, or its defaults (with a message) when it is broken.
pub fn island_settings(cx: &App) -> IslandSettings {
    settings::get(cx)
        .section::<IslandSettings>(ID)
        .unwrap_or_else(|error| {
            let message = format!("{error:#}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!("toolcrab: {message}; using island defaults");
            IslandSettings::default()
        })
}

/// Opens or closes the island window to match whether the feature runs.
pub fn sync(cx: &mut App) {
    let running = cx.global::<Features>().0.is_running(ID);
    let open = cx.try_global::<IslandUi>().is_some_and(|ui| ui.0.is_some());
    match (running, open) {
        (true, false) => {
            let built_for: Rc<RefCell<Vec<&'static str>>> = Rc::default();
            let record = built_for.clone();
            // Read at every opening, so a change in the settings shows the next time.
            let build: BuildSections = Rc::new(move |close, window, cx| {
                let running = popover::running_section_ids(cx);
                *record.borrow_mut() = running.clone();
                let configured = island_settings(cx).sections;
                let ids = shown_sections(configured.as_deref(), &running);
                popover::build_sections(&ids, Presentation::Island, close, window, cx)
            });
            let open_settings: OpenSettings =
                Rc::new(|cx| main_window::show_settings(SettingsPage::Island, cx));
            let open_on_hover = island_settings(cx).open_on_hover;
            // Reads the mode at each frame, so a change shows at the next redraw.
            let hidden: CaptureHidden =
                Rc::new(|drawn, cx| capture_hidden(capture::mode(cx), drawn));
            let before = cx.windows();
            match Island::open(build, open_settings, open_on_hover, hidden, cx) {
                Ok(island) => {
                    let settings = island_settings(cx);
                    island.set_close_on_leave(settings.close_on_leave, settings.close_delay(), cx);
                    island.set_open_on_hover(settings.open_on_hover, settings.open_delay(), cx);
                    island.set_hover_modifier(settings.hover_modifier(), cx);
                    let built: Built = Rc::default();
                    let record = built.clone();
                    island.set_quick_builder(
                        Rc::new(move |show_section, cx| {
                            let ids = strip_ids(cx);
                            *record.borrow_mut() = (ids.clone(), quick::shapes(&ids, cx));
                            let mut items = quick::build(&ids, show_section, cx);
                            if ids.contains(&widgets::ADD_ID) {
                                items.push(widgets::add_quick_item(cx));
                            }
                            items
                        }),
                        cx,
                    );
                    island.set_panel_builder(Rc::new(widgets::panel), cx);
                    island.set_open_in_window(Rc::new(main_window::show_tool), cx);
                    let mut follow = follow_quick(island.clone(), built, cx);
                    follow.push(follow_features(island.clone(), built_for, cx));
                    // The island lives while its feature runs, often without any other window,
                    // so its window keeps a `System` theme in step with macOS.
                    let opened = cx.windows().into_iter().find(|w| !before.contains(w));
                    if let Some(appearance) = opened.and_then(|w| {
                        w.update(cx, |_, window, _| theme::follow_system(window))
                            .ok()
                    }) {
                        follow.push(appearance);
                    }
                    // Only one of popover and island shows: hover waits while the popover is
                    // open, and an island that opens (click, hotkey) closes the popover.
                    island.set_popover_hooks(
                        Rc::new(|cx| !popover::is_open(cx)),
                        Rc::new(|cx| cx.defer(popover::close)),
                        cx,
                    );
                    island.set_show_activities(settings.show_activities, cx);
                    island.set_order_savers(
                        Rc::new(|order, cx| crate::tabs::save_order(&order, cx)),
                        Rc::new(|order, cx| quick::set_order(quick::Place::Island, &order, cx)),
                        cx,
                    );
                    if let Some(notices) = cx.try_global::<Notices>() {
                        let notifier = notices.0.clone();
                        island.connect_notices(
                            &notifier,
                            Rc::new(|notice, cx| allows_notice(notice.kind, &island_settings(cx))),
                            cx,
                        );
                    }
                    cx.set_global(IslandUi(Some(island), follow));
                }
                Err(error) => eprintln!("toolcrab: cannot open the island: {error:#}"),
            }
        }
        (false, true) => {
            if let Some(notices) = cx.try_global::<Notices>() {
                notices.0.disconnect();
            }
            let ui = cx.global_mut::<IslandUi>();
            ui.1.clear();
            if let Some(island) = ui.0.take() {
                island.close(cx);
            }
        }
        _ => {}
    }
}

/// The quick items of the island's last build and their shapes.
type Built = Rc<RefCell<(Vec<&'static str>, Vec<QuickShape>)>>;

/// The island's quick-strip ids: the shown quick items, then the "+" that adds a widget while
/// the widget panel is empty.
fn strip_ids(cx: &App) -> Vec<&'static str> {
    let mut ids = quick::shown(quick::Place::Island, cx);
    if widgets::strip_adds(cx) {
        ids.push(widgets::ADD_ID);
    }
    ids
}

/// Rebuilds the open island's quick strip when a timer, playback, Homebrew or clipboard change
/// alters its items (a timer starts or goes, something starts playing, updates or a likely
/// password appear); other changes cost a comparison.
fn follow_quick(island: Island, built: Built, cx: &mut App) -> Vec<Subscription> {
    let check = Rc::new(move |cx: &mut App| {
        let ids = strip_ids(cx);
        let shapes = quick::shapes(&ids, cx);
        if *built.borrow() != (ids, shapes) {
            island.reload_quick(cx);
        }
    });
    let timers = cx.global::<crate::timer::TimerUi>().0.clone();
    let audio = cx.global::<crate::AudioUi>().0.clone();
    let homebrew = cx.global::<crate::homebrew::HomebrewUi>().0.clone();
    let clipboard = cx.global::<crate::ClipboardUi>().0.clone();
    let on_audio = check.clone();
    let on_homebrew = check.clone();
    let on_clipboard = check.clone();
    vec![
        cx.observe(&timers, move |_, cx| check(cx)),
        cx.observe(&audio, move |_, cx| on_audio(cx)),
        cx.observe(&homebrew, move |_, cx| on_homebrew(cx)),
        cx.observe(&clipboard, move |_, cx| on_clipboard(cx)),
    ]
}

/// Rebuilds the island's sections when a feature with a section starts or stops; `built_for` is
/// the running ids its last build saw. Fires on every command too, which costs a comparison.
fn follow_features(
    island: Island,
    built_for: Rc<RefCell<Vec<&'static str>>>,
    cx: &mut App,
) -> Subscription {
    cx.observe_global::<Features>(move |cx| {
        let running = popover::running_section_ids(cx);
        let (stale, missing) = popover::section_changes(&built_for.borrow(), &running);
        if !stale.is_empty() || !missing.is_empty() {
            island.reload(cx);
        }
    })
}

/// The island window while the feature runs and it could be opened.
pub fn window(cx: &App) -> Option<Island> {
    cx.try_global::<IslandUi>().and_then(|ui| ui.0.clone())
}

/// Rebuilds the quick strip and the widget panel of an open island (a widget was added,
/// removed, moved or resized).
pub fn reload_quick(cx: &mut App) {
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.reload_quick(cx);
    }
}

/// Rebuilds an open island (what it shows changed in the settings).
pub fn reload(cx: &mut App) {
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.reload(cx);
    }
}

/// Closes the island at once (the tray popover is opening).
pub fn collapse(cx: &mut App) {
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.collapse(cx);
    }
}

/// The island hotkey was pressed.
pub fn hotkey(cx: &mut App) {
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.hotkey(cx);
    }
}

/// Whether the island shows section `id` (as configured, the feature may be off).
pub fn shows_section(id: &str, cx: &App) -> bool {
    let configured = island_settings(cx).sections;
    shown_sections(configured.as_deref(), &[id]).contains(&id)
}

/// Shows or hides section `id` in the island: saves `[island] sections` and rebuilds an open
/// island at once.
pub fn set_shows_section(id: &str, on: bool, cx: &mut App) {
    let configured = island_settings(cx).sections;
    let list = toggle_section(configured.as_deref(), id, on);
    settings::update(cx, |settings| settings.set_key(ID, "sections", list));
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.reload(cx);
    }
}

/// Saves `[island] close_on_leave` (keeping the section's other keys) and applies it.
pub fn set_close_on_leave(on: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "close_on_leave", on));
    apply_close_on_leave(cx);
}

/// Saves `[island] close_delay_ms` and applies it.
pub fn set_close_delay(ms: i64, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "close_delay_ms", ms));
    apply_close_on_leave(cx);
}

/// Gives an open island the saved `close_on_leave` and `close_delay_ms`.
pub fn apply_close_on_leave(cx: &mut App) {
    let settings = island_settings(cx);
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.set_close_on_leave(settings.close_on_leave, settings.close_delay(), cx);
    }
}

/// Saves one of the "On the closed island" switches (`notify_copy`, `notify_volume`,
/// `show_activities`). The notice switches apply at the next notice; activities at once.
pub fn set_closed_island_key(key: &'static str, on: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, key, on));
    if key == "show_activities" {
        apply_show_activities(cx);
    }
}

/// Gives an open island the saved `show_activities`.
pub fn apply_show_activities(cx: &mut App) {
    let on = island_settings(cx).show_activities;
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.set_show_activities(on, cx);
    }
}

/// Saves `[island] open_on_hover` (keeping the section's other keys) and applies it.
pub fn set_open_on_hover(on: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "open_on_hover", on));
    apply_open_on_hover(cx);
}

/// Saves `[island] open_delay_ms` and applies it.
pub fn set_open_delay(ms: i64, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "open_delay_ms", ms));
    apply_open_on_hover(cx);
}

/// Gives an open island the saved `open_on_hover` and `open_delay_ms`.
pub fn apply_open_on_hover(cx: &mut App) {
    let settings = island_settings(cx);
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.set_open_on_hover(settings.open_on_hover, settings.open_delay(), cx);
    }
}

/// Saves `[island] hover_modifier` (a value of `HOVER_MODIFIER_CHOICES`) and applies it.
pub fn set_hover_modifier(value: &str, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key(ID, "hover_modifier", value));
    apply_hover_modifier(cx);
}

/// Gives an open island the saved `hover_modifier`.
pub fn apply_hover_modifier(cx: &mut App) {
    let key = island_settings(cx).hover_modifier();
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.set_hover_modifier(key, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_island_defaults_to_the_notch_and_the_config_wins() {
        let mut settings = Settings::default();
        assert!(feature_enabled(&settings, ID, true));
        assert!(!feature_enabled(&settings, ID, false));
        settings.features.insert(ID.into(), true);
        assert!(
            feature_enabled(&settings, ID, false),
            "turned on without a notch"
        );
        settings.features.insert(ID.into(), false);
        assert!(
            !feature_enabled(&settings, ID, true),
            "turned off with a notch"
        );
    }

    #[test]
    fn each_notice_kind_follows_its_switch_and_others_always_show() {
        use toolcrab_audio::service::VOLUME_NOTICE;
        use toolcrab_clipboard::service::COPIED_NOTICE;
        let mut settings = IslandSettings::default();
        assert!(allows_notice(COPIED_NOTICE, &settings));
        assert!(allows_notice(VOLUME_NOTICE, &settings));
        settings.notify_copy = false;
        assert!(!allows_notice(COPIED_NOTICE, &settings));
        assert!(allows_notice(VOLUME_NOTICE, &settings), "independent");
        settings.notify_volume = false;
        assert!(!allows_notice(VOLUME_NOTICE, &settings));
        assert!(allows_notice("debug.notice", &settings));
        assert!(
            allows_notice(toolcrab_clipboard::service::PASSWORD_NOTICE, &settings),
            "the password notice follows [clipboard] password_signal instead"
        );
    }

    #[test]
    fn every_password_notice_fits_its_ears_untruncated() {
        use toolcrab_clipboard::service::{
            password_deleted_notice, password_notice, password_skipped_notice,
        };
        use toolcrab_core::notice::Detail;
        use toolcrab_island::service::geometry::{EarContent, Rect, Screen, ear_side};
        use toolcrab_island::service::tuning::*;
        // The real width needs a window's text system; 0.75 em per character is above the
        // average advance of the island's font, so a string that fits here fits on screen.
        let wide = |text: &str| text.chars().count() as f32 * 0.75 * NOTICE_TEXT_SIZE;
        let screen = |notch| Screen {
            frame: Rect {
                x: 0.0,
                y: 0.0,
                width: 1512.0,
                height: 982.0,
            },
            menu_bar_height: 37.0,
            notch,
        };
        for notice in [
            password_notice(),
            password_deleted_notice(),
            password_skipped_notice(),
        ] {
            let right = match &notice.detail {
                Some(Detail::Text(text)) => wide(&toolcrab_island::ui::label_text(text)),
                Some(Detail::Meter(_)) => panic!("a password notice has no meter"),
                None => 0.0,
            };
            let content = EarContent {
                left: GLYPH_SIZE + GLYPH_GAP + wide(&toolcrab_island::ui::label_text(&notice.text)),
                right,
            };
            assert!(
                ear_side(&screen(Some((185.0, 32.0))), content) < MAX_EAR_WIDTH,
                "{notice:?} is cut on a notch"
            );
            assert!(
                ear_side(&screen(None), content) < (MAX_CAPSULE_WIDTH - CAPSULE_WIDTH) / 2.0,
                "{notice:?} is cut in a capsule"
            );
        }
    }

    #[test]
    fn the_island_hides_while_it_draws_the_clipboard_or_always() {
        for drawn in [None, Some("audio"), Some("timer"), Some("clipboard")] {
            let clipboard = drawn == Some("clipboard");
            assert_eq!(
                capture_hidden(CaptureMode::Clipboard, drawn),
                clipboard,
                "{drawn:?}"
            );
            assert!(capture_hidden(CaptureMode::Always, drawn), "{drawn:?}");
            assert!(!capture_hidden(CaptureMode::Never, drawn), "{drawn:?}");
        }
    }

    #[test]
    fn other_features_keep_their_default_on() {
        let mut settings = Settings::default();
        assert!(feature_enabled(&settings, "clipboard", false));
        settings.features.insert("audio".into(), false);
        assert!(!feature_enabled(&settings, "audio", true));
    }
}
