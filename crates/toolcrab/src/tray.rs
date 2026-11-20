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

const MENU_SETTINGS: &str = "settings";
const MENU_QUIT: &str = "quit";

/// The tray icon's right-click menu.
fn tray_menu() -> Vec<TrayMenuItem> {
    vec![
        TrayMenuItem::Action {
            id: MENU_SETTINGS.into(),
            title: t!("menus.app.settings"),
        },
        TrayMenuItem::Separator,
        TrayMenuItem::Action {
            id: MENU_QUIT.into(),
            title: t!("menus.app.quit"),
        },
    ]
}

/// Sets the tray menu again in the current language (after a change of it).
pub fn retitle(cx: &App) {
    if let Some(tray) = cx.try_global::<TrayIcon>()
        && let Err(error) = tray.0.retitle(&tray_menu())
    {
        eprintln!("toolcrab: {error:#}");
    }
}

/// Creates the tray icon (with its right-click menu) where the OS has one, registers the
/// hotkeys and starts a foreground task that toggles the popover on a left click (last section shown) or a
/// feature's hotkey press (its section).
pub fn start(cx: &mut App) -> anyhow::Result<()> {
    // The tray and hotkey callbacks run inside AppKit event handling, where GPUI's `cx` is not
    // available, so they travel to a GPUI task through a channel.
    let (sender, mut events) = mpsc::unbounded::<AppEvent>();
    // Without a tray the app runs with its main window (which every start opens) and hotkeys.
    if toolcrab_platform::capabilities().tray {
        let tray_sender = sender.clone();
        let tray = toolcrab_platform::create_tray(
            tray_menu(),
            Box::new(move |event| {
                let _ = tray_sender.unbounded_send(AppEvent::Tray(event));
            }),
        )?;
        cx.set_global(TrayIcon(tray));
    }
    let mut hotkeys: Vec<Box<dyn HotkeyRegistration>> = Vec::new();
    hotkeys.extend(register(
        &island::island_settings(cx).hotkey,
        "island",
        || AppEvent::IslandHotkey,
        sender.clone(),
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
    Ok(())
}

/// The tray icon, for placing the popover under it without a click.
struct TrayIcon(Box<dyn toolcrab_platform::Tray>);

impl Global for TrayIcon {}

/// Where a popover opened without a click goes: under the tray icon. With the icon hidden
/// (full menu bar), a far-right anchor puts it at the right edge of the screen under the
/// menu bar.
pub fn tray_anchor(cx: &App) -> ScreenRect {
    cx.try_global::<TrayIcon>()
        .and_then(|tray| tray.0.anchor())
        .unwrap_or(ScreenRect {
            x: f64::from(u32::MAX),
            y: 0.0,
            width: 0.0,
            height: 24.0,
        })
}

/// Registers hotkey `text` of `what` (the island or a feature id) to send what `event` makes.
/// An empty text means no hotkey; a bad or taken one is reported in one line and the app runs
/// without it.
fn register(
    text: &str,
    what: &str,
    event: impl Fn() -> AppEvent + Send + 'static,
    sender: UnboundedSender<AppEvent>,
) -> Option<Box<dyn HotkeyRegistration>> {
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
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_has_settings_separator_quit() {
        let menu = tray_menu();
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
            toolcrab_platform::same_menu_layout(&menu, &tray_menu()),
            "a new language only retitles"
        );
    }
}
