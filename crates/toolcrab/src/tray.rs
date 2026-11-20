//! The tray icon with its right-click menu and the global hotkeys: a left click toggles the
//! popover on the section shown last, a feature's hotkey (`FeatureUi::hotkey`) on its section,
//! the island's hotkey opens the island.

use futures::StreamExt;
use futures::channel::mpsc;
use futures::channel::mpsc::UnboundedSender;
use gpui::{App, Global};
use toolcrab_platform::{
    Hotkey, HotkeyRegistration, ScreenRect, TrayButton, TrayEvent, TrayMenuItem,
};
use toolcrab_ui::feature::UiRegistry;
use toolcrab_ui::t;

use crate::settings_window::SettingsPage;
use crate::{island, main_window, popover};

/// What happened on the tray icon or a hotkey.
enum AppEvent {
    Tray(TrayEvent),
    /// The hotkey of the feature with this id: its section.
    Hotkey(&'static str),
    IslandHotkey,
}

const MENU_OPEN: &str = "open";
const MENU_SETTINGS: &str = "settings";
const MENU_QUIT: &str = "quit";

/// The tray icon's menu. `with_open` adds an entry that opens the app, for a tray whose clicks
/// do not reach the app (`toolcrab_platform::tray_reports_clicks`).
fn tray_menu(with_open: bool) -> Vec<TrayMenuItem> {
    let open = with_open.then(|| TrayMenuItem::Action {
        id: MENU_OPEN.into(),
        title: t!("menus.app.open"),
    });
    open.into_iter()
        .chain([
            TrayMenuItem::Action {
                id: MENU_SETTINGS.into(),
                title: t!("menus.app.settings"),
            },
            TrayMenuItem::Separator,
            TrayMenuItem::Action {
                id: MENU_QUIT.into(),
                title: t!("menus.app.quit"),
            },
        ])
        .collect()
}

/// The menu for this system's tray.
fn this_tray_menu() -> Vec<TrayMenuItem> {
    tray_menu(!toolcrab_platform::tray_reports_clicks())
}

/// Sets the tray menu again in the current language (after a change of it).
pub fn retitle(cx: &App) {
    if let Some(tray) = cx.try_global::<TrayIcon>()
        && let Err(error) = tray.0.retitle(&this_tray_menu())
    {
        eprintln!("toolcrab: {error:#}");
    }
}

/// Creates the tray icon (with its menu) where the session has one, registers the hotkeys and
/// starts a foreground task that toggles the popover on a left click (last section shown) or a
/// feature's hotkey press (its section). A tray that cannot be created is reported in one line
/// and the app runs with its main window.
pub fn start(cx: &mut App) {
    // The tray and hotkey callbacks run inside OS event handling (or the tray's own thread),
    // where GPUI's `cx` is not available, so they travel to a GPUI task through a channel.
    let (sender, mut events) = mpsc::unbounded::<AppEvent>();
    // Without a tray the app runs with its main window (which every start opens) and hotkeys.
    if toolcrab_platform::capabilities().tray.usable() {
        let tray_sender = sender.clone();
        let created = toolcrab_platform::create_tray(
            this_tray_menu(),
            Box::new(move |event| {
                let _ = tray_sender.unbounded_send(AppEvent::Tray(event));
            }),
        );
        match created {
            Ok(tray) => cx.set_global(TrayIcon(tray)),
            Err(error) => eprintln!("toolcrab: no tray icon: {error:#}"),
        }
    }
    let mut hotkeys: Vec<Box<dyn HotkeyRegistration>> = Vec::new();
    let island_hotkey = island::island_settings(cx).hotkey;
    hotkeys.extend(register(
        &island_hotkey,
        "island",
        || AppEvent::IslandHotkey,
        sender.clone(),
        cx,
    ));
    let wanted: Vec<(&'static str, String)> = cx
        .global::<UiRegistry>()
        .iter()
        .filter_map(|ui| ui.hotkey(cx).map(|text| (ui.id(), text)))
        .collect();
    for (id, text) in wanted {
        hotkeys.extend(register(
            &text,
            id,
            move || AppEvent::Hotkey(id),
            sender.clone(),
            cx,
        ));
    }

    cx.spawn(async move |cx| {
        let _hotkeys = hotkeys;
        while let Some(event) = events.next().await {
            let (anchor, wanted) = match event {
                AppEvent::Tray(TrayEvent::Click(click)) if click.button == TrayButton::Left => {
                    (click.anchor, None)
                }
                AppEvent::Tray(TrayEvent::Click(_)) => continue,
                AppEvent::IslandHotkey => {
                    cx.update(island::hotkey);
                    continue;
                }
                AppEvent::Tray(TrayEvent::Menu(id)) => {
                    cx.update(|cx| match id.as_str() {
                        MENU_OPEN => main_window::raise_or_open(cx),
                        MENU_SETTINGS => main_window::show_settings(SettingsPage::GENERAL, cx),
                        MENU_QUIT => cx.quit(),
                        _ => {}
                    });
                    continue;
                }
                AppEvent::Hotkey(section) => (cx.update(|cx| tray_anchor(cx)), Some(section)),
            };
            cx.update(|cx| popover::toggle_app(anchor, wanted, cx));
        }
    })
    .detach();
}

/// The tray icon, for placing the popover under it without a click.
struct TrayIcon(Box<dyn toolcrab_platform::Tray>);

impl Global for TrayIcon {}

/// The tray icon's frame, for placing a popover opened without a click under it; `None` with
/// the icon hidden (full menu bar), no tray, or a system that gives no position.
pub fn tray_anchor(cx: &App) -> Option<ScreenRect> {
    cx.try_global::<TrayIcon>().and_then(|tray| tray.0.anchor())
}

/// Where the popover goes: under `anchor`, else at the top-right corner of the primary display
/// under its menu bar (`toolcrab_platform::fallback_anchor`); without any display, at a
/// far-right anchor, which no screen shows.
pub fn anchor_or_fallback(anchor: Option<ScreenRect>) -> ScreenRect {
    anchor.unwrap_or_else(|| {
        toolcrab_platform::displays()
            .first()
            .map_or(FAR_RIGHT, toolcrab_platform::fallback_anchor)
    })
}

/// An anchor right of every display, at the top.
const FAR_RIGHT: ScreenRect = ScreenRect {
    x: u32::MAX as f64,
    y: 0.0,
    width: 0.0,
    height: toolcrab_platform::FALLBACK_ANCHOR_HEIGHT,
};

/// Registers hotkey `text` of `what` (the island or a feature id) to send what `event` makes.
/// An empty text, or a session without `global_hotkeys`, means no hotkey (and no report); a
/// bad or taken one is reported in one line and the app runs without it.
fn register(
    text: &str,
    what: &'static str,
    event: impl Fn() -> AppEvent + Send + 'static,
    sender: UnboundedSender<AppEvent>,
    cx: &mut App,
) -> Option<Box<dyn HotkeyRegistration>> {
    toolcrab_ui::hotkeys::set_problem(cx, what, text, None);
    let offered = toolcrab_platform::capabilities();
    if !offered.offers(Some(toolcrab_platform::Capability::GlobalHotkeys)) {
        return None;
    }
    let hotkey = match Hotkey::parse(text) {
        Ok(Some(hotkey)) => hotkey,
        Ok(None) => return None,
        Err(problem) => {
            eprintln!("toolcrab: no {what} hotkey: {problem}");
            return None;
        }
    };
    let on_press = Box::new(move || {
        let _ = sender.unbounded_send(event());
    });
    match toolcrab_platform::register_hotkey(hotkey, on_press) {
        Ok(registration) => Some(registration),
        Err(error) => {
            eprintln!("toolcrab: no {what} hotkey `{text}`: {error:#}");
            if error
                .downcast_ref::<toolcrab_platform::HotkeyTaken>()
                .is_some()
            {
                let taken = Some(toolcrab_ui::hotkeys::HotkeyProblem::Taken);
                toolcrab_ui::hotkeys::set_problem(cx, what, text, taken);
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_has_settings_separator_quit() {
        let menu = tray_menu(false);
        assert_eq!(
            toolcrab_platform::menu_choice(&menu, 0),
            Some(MENU_SETTINGS)
        );
        assert_eq!(menu[1], TrayMenuItem::Separator);
        assert_eq!(toolcrab_platform::menu_choice(&menu, 2), Some(MENU_QUIT));
        assert_eq!(menu.len(), 3);
        assert_eq!(
            menu[0],
            TrayMenuItem::Action {
                id: MENU_SETTINGS.into(),
                title: "Settings…".into()
            }
        );
        assert_eq!(
            menu[2],
            TrayMenuItem::Action {
                id: MENU_QUIT.into(),
                title: "Quit Toolcrab".into()
            }
        );
        assert!(
            toolcrab_platform::same_menu_layout(&menu, &tray_menu(false)),
            "a new language only retitles"
        );
    }

    #[test]
    fn a_tray_without_clicks_opens_the_app_from_its_first_entry() {
        let menu = tray_menu(true);
        assert_eq!(
            menu[0],
            TrayMenuItem::Action {
                id: MENU_OPEN.into(),
                title: "Open Toolcrab".into()
            }
        );
        assert_eq!(menu[1..], tray_menu(false)[..], "the rest stays as it is");
        assert!(toolcrab_platform::same_menu_layout(&menu, &tray_menu(true)));
        assert!(
            !toolcrab_platform::same_menu_layout(&menu, &tray_menu(false)),
            "the two menus are not retitles of each other"
        );
    }

    #[test]
    fn this_systems_menu_has_an_open_entry_exactly_when_clicks_do_not_arrive() {
        let has_open = toolcrab_platform::menu_choice(&this_tray_menu(), 0) == Some(MENU_OPEN);
        assert_eq!(has_open, !toolcrab_platform::tray_reports_clicks());
    }
}
