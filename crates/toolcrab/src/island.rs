//! Runs the island window while the island feature runs, and gives it the sections of the
//! other running features (the island crate knows none of them).

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{App, Global, Subscription};
use toolcrab_core::notice::Notifier;
use toolcrab_island::ui::{BuildSections, CaptureHidden, Island, OpenSettings};
use toolcrab_island::{
    ID, IslandSettings, default_sections, reordered_sections, shown_sections, toggle_section,
};
use toolcrab_ui::feature::UiRegistry;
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

/// Whether the island is hidden from capture under `mode` while it draws section `drawn`
/// (`None`: closed, peeking or empty). Its quick strip, widget panel and ears never show
/// clipboard entries; the clipboard section holds the cards and the password card.
fn capture_hidden(mode: CaptureMode, drawn: Option<&str>) -> bool {
    mode.hides(capture::shows_clipboard(drawn))
}

/// `toolcrab_island::closed_shape_is_strip` on the primary screen now; false outside the app
/// (`crate::app_runs`), which reads no screen. Main thread only. In a test build always true,
/// so a test never depends on the machine's screen.
pub fn closed_shape_is_strip() -> bool {
    #[cfg(test)]
    return true;
    #[cfg(not(test))]
    strip_on_screen(crate::app_runs(), toolcrab_platform::top_of_screen)
}

/// Whether the closed island is a strip on the screen `top` reads; `top` is read only when
/// `app_runs`.
fn strip_on_screen(
    app_runs: bool,
    top: impl FnOnce() -> Option<toolcrab_platform::TopOfScreen>,
) -> bool {
    app_runs && top().is_some_and(|top| toolcrab_island::closed_shape_is_strip(&top))
}

/// The `[island]` section, or its defaults when it is broken.
pub fn island_settings(cx: &App) -> IslandSettings {
    settings::section(cx, ID)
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
            let build: BuildSections = Rc::new(move |close, debug, window, cx| {
                let running = popover::running_section_ids(cx);
                *record.borrow_mut() = running.clone();
                let configured = island_settings(cx).sections;
                let ids = shown_sections(configured.as_deref(), &running);
                popover::build_sections(&ids, Presentation::Island, close, debug, window, cx)
            });
            let open_settings: OpenSettings =
                Rc::new(|cx| main_window::show_settings(SettingsPage::ISLAND, cx));
            let open_on_hover = island_settings(cx).open_on_hover;
            // Reads the mode at each frame, so a change shows at the next redraw.
            let hidden: CaptureHidden =
                Rc::new(|drawn, cx| capture_hidden(capture::mode(cx), drawn));
            let before = cx.windows();
            let strip_thickness = island_settings(cx).strip_thickness();
            match Island::open(
                build,
                open_settings,
                open_on_hover,
                strip_thickness,
                hidden,
                cx,
            ) {
                Ok(island) => {
                    let settings = island_settings(cx);
                    let capabilities = toolcrab_platform::capabilities();
                    island.set_close_on_leave(
                        settings.closes_on_leave(&capabilities),
                        settings.close_delay(),
                        cx,
                    );
                    island.set_open_on_hover(settings.open_on_hover, settings.open_delay(), cx);
                    island.set_hover_modifier(settings.hover_key(&capabilities), cx);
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
                    island.set_attention_runner(Rc::new(crate::attention::choose), cx);
                    island.set_attention_source(Rc::new(crate::attention::told), cx);
                    let mut follow = follow_quick(island.clone(), built, cx);
                    follow.push(follow_features(island.clone(), built_for, cx));
                    // The island lives while its feature runs, often without any other window,
                    // so its window keeps a `System` theme in step with macOS.
                    let opened = cx.windows().into_iter().find(|w| !before.contains(w));
                    if let Some(appearance) = opened.and_then(|w| {
                        w.update(cx, |_, window, cx| theme::follow_system(window, cx))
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
                    island.set_show_activities(
                        settings.show_activities,
                        settings.activities_in_island(),
                        cx,
                    );
                    island.set_pulse_for_attention(settings.pulse_for_attention, cx);
                    island.set_order_savers(
                        Rc::new(|order, cx| save_section_order(&order, cx)),
                        Rc::new(|order, cx| quick::set_order(quick::Place::Island, &order, cx)),
                        cx,
                    );
                    if let Some(notices) = cx.try_global::<Notices>() {
                        let notifier = notices.0.clone();
                        island.connect_notices(
                            &notifier,
                            Rc::new(|notice, cx| island_settings(cx).allows(notice)),
                            cx,
                        );
                    }
                    cx.set_global(IslandUi(Some(island), follow));
                }
                Err(error) => log::error!("cannot open the island: {error:#}"),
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

/// Rebuilds the open island's quick strip when a feature's change may alter its items (its
/// automatic items or their shapes, its attention items); other changes cost a comparison. An
/// attention change also redraws the island, whose tab marks and attention mark follow it.
fn follow_quick(island: Island, built: Built, cx: &mut App) -> Vec<Subscription> {
    let marked = island.clone();
    let check = Rc::new(move |cx: &mut App| {
        let ids = strip_ids(cx);
        let shapes = quick::shapes(&ids, cx);
        if *built.borrow() != (ids, shapes) {
            island.reload_quick(cx);
        }
    });
    let uis = cx.global::<UiRegistry>().clone();
    let mut follow = Vec::new();
    for ui in uis.iter() {
        let on_quick = check.clone();
        follow.extend(ui.observe_quick(Rc::new(move |cx| on_quick(cx)), cx));
        let (on_attention, marked) = (check.clone(), marked.clone());
        follow.extend(ui.observe_attention(
            Rc::new(move |cx| {
                on_attention(cx);
                marked.redraw(cx);
            }),
            cx,
        ));
    }
    follow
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

/// Whether the island shows section `id` (as configured, the feature may be off; the default
/// depends on the running sections).
pub fn shows_section(id: &str, cx: &App) -> bool {
    match island_settings(cx).sections {
        Some(configured) => configured.iter().any(|chosen| chosen == id),
        None => default_sections(&popover::running_section_ids(cx)).contains(&id),
    }
}

/// `[island] sections` with section `id` shown (`on`) or hidden.
pub fn sections_after(id: &str, on: bool, cx: &App) -> Vec<String> {
    let running = popover::running_section_ids(cx);
    toggle_section(island_settings(cx).sections.as_deref(), &running, id, on)
}

/// Saves `[island] sections` after the island's tabs were dragged into `shown`.
fn save_section_order(shown: &[gpui::SharedString], cx: &mut App) {
    let running = popover::running_section_ids(cx);
    let shown: Vec<&str> = shown.iter().map(gpui::SharedString::as_ref).collect();
    let configured = island_settings(cx).sections;
    if let Some(list) = reordered_sections(configured.as_deref(), &running, &shown) {
        settings::update(cx, |settings| settings.set_key(ID, "sections", list));
    }
}

/// Gives an open island the saved `close_on_leave` and `close_delay_ms`.
pub fn apply_close_on_leave(cx: &mut App) {
    let settings = island_settings(cx);
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        let on = settings.closes_on_leave(&toolcrab_platform::capabilities());
        island.set_close_on_leave(on, settings.close_delay(), cx);
    }
}

/// Gives an open island the saved `strip_thickness`.
pub fn apply_strip_thickness(cx: &mut App) {
    let points = island_settings(cx).strip_thickness();
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.set_strip_thickness(points, cx);
    }
}

/// Gives an open island the saved `pulse_for_attention`.
pub fn apply_pulse_for_attention(cx: &mut App) {
    let on = island_settings(cx).pulse_for_attention;
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.set_pulse_for_attention(on, cx);
    }
}

/// Gives an open island the saved `show_activities` and `activities_in`, and the tray icon
/// what it shows of them.
pub fn apply_show_activities(cx: &mut App) {
    let settings = island_settings(cx);
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.set_show_activities(
            settings.show_activities,
            settings.activities_in_island(),
            cx,
        );
    }
    crate::tray::update_mark(cx);
}

/// Gives an open island the saved `open_on_hover` and `open_delay_ms`.
pub fn apply_open_on_hover(cx: &mut App) {
    let settings = island_settings(cx);
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.set_open_on_hover(settings.open_on_hover, settings.open_delay(), cx);
    }
}

/// Gives an open island the saved `hover_modifier`.
pub fn apply_hover_modifier(cx: &mut App) {
    let key = island_settings(cx).hover_key(&toolcrab_platform::capabilities());
    if let Some(island) = cx.try_global::<IslandUi>().and_then(|ui| ui.0.as_ref()) {
        let island = island.clone();
        island.set_hover_modifier(key, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_core::Settings;

    #[test]
    fn only_the_app_reads_the_screen_for_the_strip() {
        use toolcrab_platform::{NotchSize, ScreenRect, TopOfScreen};
        let top = |notch: Option<NotchSize>, over_foreign_content| TopOfScreen {
            screen: ScreenRect {
                x: 0.0,
                y: 0.0,
                width: 1440.0,
                height: 900.0,
            },
            menu_bar_height: 24.0,
            notch,
            centre_x: None,
            over_foreign_content,
        };
        let notch = Some(NotchSize {
            width: 180.0,
            height: 32.0,
        });
        // The CLI and `toolcrab mcp` (the test process is not the app either).
        assert!(!crate::app_runs());
        assert!(!strip_on_screen(false, || panic!("read the screen")));
        assert!(strip_on_screen(true, || Some(top(None, true))));
        assert!(!strip_on_screen(true, || Some(top(None, false))));
        assert!(!strip_on_screen(true, || Some(top(notch, true))));
        assert!(!strip_on_screen(true, || None));
    }

    #[test]
    fn the_island_is_on_by_default_and_the_config_wins() {
        let mut settings = Settings::default();
        assert!(settings.feature_enabled(ID));
        settings.features.insert(ID.into(), false);
        assert!(!settings.feature_enabled(ID));
    }

    #[test]
    fn each_feature_notice_follows_its_switch_and_others_always_show() {
        use toolcrab_audio::service::{SystemOutput, output_notice, volume_notice};
        use toolcrab_clipboard::service::{EntryKind, copied_notice, password_notice};
        use toolcrab_platform::{OutputDevice, Transport};
        let copied = copied_notice(&EntryKind::Text { text: "x".into() });
        let output = |volume| SystemOutput {
            device: Some("speakers".into()),
            muted: Some(false),
            volume: Some(volume),
        };
        let volume = volume_notice(Some(&output(0.2)), &output(0.8)).unwrap();
        let device = output_notice(&OutputDevice {
            uid: "uid".into(),
            name: "Headphones".into(),
            transport: Transport::Headphones,
        });
        for notice in [&copied, &volume, &device] {
            let key = notice.island_switch.unwrap();
            assert!(toolcrab_island::NOTICE_SWITCHES.contains(&key), "{key}");
        }
        let mut settings = IslandSettings::default();
        assert!(settings.allows(&copied) && settings.allows(&volume) && settings.allows(&device));
        settings.notify_copy = false;
        assert!(!settings.allows(&copied));
        assert!(
            settings.allows(&volume) && settings.allows(&device),
            "independent"
        );
        settings.notify_volume = false;
        assert!(!settings.allows(&volume) && !settings.allows(&device));
        settings.show_activities = false;
        let unswitched = toolcrab_core::notice::Notice::new(
            "debug.notice",
            toolcrab_core::notice::Glyph::Clipboard,
            "x",
        );
        assert!(settings.allows(&unswitched));
        assert!(
            settings.allows(&password_notice()),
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
            centre_x: None,
            over_foreign_content: false,
            strip_thickness: DEFAULT_STRIP_THICKNESS as f32,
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
                {
                    let sides = ear_side(&screen(Some((185.0, 32.0))), content);
                    sides.left.max(sides.right) < MAX_EAR_WIDTH
                },
                "{notice:?} is cut on a notch"
            );
            assert!(
                ear_side(&screen(None), content).left < (MAX_CAPSULE_WIDTH - CAPSULE_WIDTH) / 2.0,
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
}
