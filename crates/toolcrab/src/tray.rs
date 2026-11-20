//! The tray icon with its right-click menu and the global hotkeys: a left click toggles the
//! popover on the section shown last, a feature's hotkey (`FeatureUi::hotkey`) on its section,
//! the island's hotkey opens the island. All hotkeys are registered at once
//! (`register_hotkeys`), only those of what this session can run.

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Global};
use toolcrab_platform::{
    Capability, Hotkey, HotkeyBinding, HotkeyEvent, HotkeyRequest, HotkeysState, HotkeysStatus,
    ScreenRect, TrayButton, TrayClick, TrayEvent, TrayMenuItem,
};
use toolcrab_ui::feature::UiRegistry;
use toolcrab_ui::t;

use crate::settings_window::SettingsPage;
use crate::{island, main_window, popover};

/// What happened on the tray icon or the hotkeys.
enum AppEvent {
    Tray(TrayEvent),
    /// A press of the island's hotkey (id `island`) or of a feature's (its id: its section).
    Hotkeys(HotkeyEvent),
}

const ISLAND: &str = toolcrab_island::ID;

const MENU_OPEN: &str = "open";
const MENU_SETTINGS: &str = "settings";
const MENU_QUIT: &str = "quit";

/// The tray icon's menu. `with_open` adds an entry that toggles the popover as a click does, for
/// a tray whose clicks do not reach the app (`toolcrab_platform::tray_reports_clicks`).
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
    let texts = hotkey_set(
        island::island_settings(cx).hotkey,
        cx.global::<UiRegistry>()
            .iter()
            .filter_map(|ui| ui.hotkey(cx).map(|text| (ui.id(), text)))
            .collect(),
        |id| toolcrab_platform::capabilities().offers(crate::features::needs(id)),
    );
    for (id, text) in &texts {
        toolcrab_ui::hotkeys::set_problem(cx, id, text, None);
    }
    let hotkeys = toolcrab_platform::capabilities()
        .offers(Some(Capability::GlobalHotkeys))
        .then(|| {
            let hotkey_sender = sender.clone();
            let hotkeys = toolcrab_platform::register_hotkeys(
                crate::APP_ID,
                texts.iter().map(|(id, text)| request(id, text)).collect(),
                Box::new(move |event| {
                    let _ = hotkey_sender.unbounded_send(AppEvent::Hotkeys(event));
                }),
            );
            report(&hotkeys.status(), &texts, cx);
            hotkeys
        });

    cx.spawn(async move |cx| {
        let _hotkeys = hotkeys;
        while let Some(event) = events.next().await {
            let (anchor, wanted) = match event {
                AppEvent::Tray(TrayEvent::Click(click)) if click.button == TrayButton::Left => {
                    (click_frame(click), None)
                }
                AppEvent::Tray(TrayEvent::Click(_)) => continue,
                AppEvent::Hotkeys(HotkeyEvent::Pressed(ISLAND)) => {
                    cx.update(island::hotkey);
                    continue;
                }
                AppEvent::Hotkeys(HotkeyEvent::Changed(status)) => {
                    cx.update(|cx| report(&status, &texts, cx));
                    continue;
                }
                AppEvent::Tray(TrayEvent::Menu(id)) => {
                    cx.update(|cx| match id.as_str() {
                        MENU_OPEN => popover::toggle_app(None, None, cx),
                        MENU_SETTINGS => main_window::show_settings(SettingsPage::GENERAL, cx),
                        MENU_QUIT => cx.quit(),
                        _ => {}
                    });
                    continue;
                }
                AppEvent::Hotkeys(HotkeyEvent::Pressed(section)) => {
                    (cx.update(|cx| tray_anchor(cx)), Some(section))
                }
            };
            cx.update(|cx| popover::toggle_app(anchor, wanted, cx));
        }
    })
    .detach();
}

/// Where a popover opened by `click` goes under: the icon's frame, else the reported point
/// where it is usable (`click_anchor`), else nowhere (`layout::place` picks a corner). Main
/// thread.
fn click_frame(click: TrayClick) -> Option<ScreenRect> {
    click.anchor.or_else(|| {
        let (x, y) = click.point?;
        toolcrab_platform::click_anchor(x, y, &toolcrab_platform::displays())
    })
}

/// The tray icon, for placing the popover under it without a click.
struct TrayIcon(Box<dyn toolcrab_platform::Tray>);

impl Global for TrayIcon {}

/// The tray icon's frame, for placing a popover opened without a click under it; `None` with
/// the icon hidden (full menu bar), no tray, or a system that gives no position.
pub fn tray_anchor(cx: &App) -> Option<ScreenRect> {
    cx.try_global::<TrayIcon>().and_then(|tray| tray.0.anchor())
}

/// The app's hotkeys with the texts the settings give: the island's, then each feature's that
/// has one, of what this session can run (`runs`: by id).
fn hotkey_set(
    island: String,
    features: Vec<(&'static str, String)>,
    runs: impl Fn(&str) -> bool,
) -> Vec<(&'static str, String)> {
    std::iter::once((ISLAND, island))
        .chain(features)
        .filter(|(id, _)| runs(id))
        .collect()
}

/// The request for hotkey `id` with settings text `text`: an empty text asks for no key, a bad
/// one is reported in one line and asks for none either (the desktop may still let the user
/// pick one).
fn request(id: &'static str, text: &str) -> HotkeyRequest {
    let preferred = Hotkey::parse(text).unwrap_or_else(|problem| {
        eprintln!("toolcrab: no {id} hotkey: {problem}");
        None
    });
    HotkeyRequest {
        id,
        description: t!(&format!("features.{id}.name")),
        preferred,
    }
}

/// Says in one line each what keeps hotkeys from working; a taken one also goes to the
/// Settings page.
fn report(status: &HotkeysStatus, texts: &[(&'static str, String)], cx: &mut App) {
    if let Some(problem) = state_problem(&status.state) {
        eprintln!("toolcrab: no hotkeys: {problem}");
    }
    for (id, text) in texts {
        if let HotkeyBinding::Failed { message, taken } = status.binding(id) {
            eprintln!("toolcrab: no {id} hotkey `{text}`: {message}");
            if *taken {
                let taken = Some(toolcrab_ui::hotkeys::HotkeyProblem::Taken);
                toolcrab_ui::hotkeys::set_problem(cx, id, text, taken);
            }
        }
    }
}

/// Why no hotkey works in `state`; `None` while they do or may.
fn state_problem(state: &HotkeysState) -> Option<String> {
    match state {
        HotkeysState::Pending | HotkeysState::Ready => None,
        HotkeysState::Cancelled => Some("the desktop's shortcut dialog was dismissed".into()),
        HotkeysState::DesktopFileMissing => Some(format!(
            "the desktop binds keys only for an installed {}.desktop",
            crate::APP_ID
        )),
        HotkeysState::Unsupported => Some("the desktop offers no global shortcuts".into()),
        HotkeysState::Failed(message) => Some(message.clone()),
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

    #[test]
    fn the_hotkey_set_is_the_island_then_the_features_of_what_runs() {
        let features = vec![
            ("clipboard", "cmd+shift+v".into()),
            ("audio", String::new()),
        ];
        assert_eq!(
            hotkey_set("ctrl+opt+cmd+i".into(), features.clone(), |_| true),
            [
                (ISLAND, "ctrl+opt+cmd+i".to_string()),
                ("clipboard", "cmd+shift+v".into()),
                ("audio", String::new()),
            ],
            "an empty text keeps its id: the desktop may let the user pick a key"
        );
        assert_eq!(
            hotkey_set(String::new(), features.clone(), |id| id != ISLAND),
            [
                ("clipboard", "cmd+shift+v".to_string()),
                ("audio", String::new())
            ]
        );
        assert_eq!(
            hotkey_set("ctrl+opt+cmd+i".into(), features, |id| id == "audio"),
            [("audio", String::new())]
        );
        assert!(hotkey_set(String::new(), Vec::new(), |_| false).is_empty());
    }

    #[test]
    fn a_request_names_its_feature_and_asks_only_for_a_valid_key() {
        let valid = request("clipboard", " cmd+shift+v ");
        assert_eq!(valid.id, "clipboard");
        assert_eq!(valid.description, "Clipboard history");
        assert_eq!(valid.preferred, Hotkey::parse("cmd+shift+v").unwrap());
        assert!(valid.preferred.is_some());
        assert_eq!(request(ISLAND, "").description, "Island");
        assert_eq!(request(ISLAND, "").preferred, None);
        assert_eq!(request(ISLAND, "shift+v").preferred, None, "too weak");
        assert_eq!(request(ISLAND, "cmd+").preferred, None, "malformed");
        assert_eq!(
            request(ISLAND, "f5").preferred,
            Hotkey::parse("f5").unwrap()
        );
    }

    #[test]
    fn every_state_that_stops_the_hotkeys_is_said() {
        assert_eq!(state_problem(&HotkeysState::Pending), None);
        assert_eq!(state_problem(&HotkeysState::Ready), None);
        for state in [
            HotkeysState::Cancelled,
            HotkeysState::Unsupported,
            HotkeysState::Failed("no bus".into()),
        ] {
            assert!(state_problem(&state).is_some_and(|text| !text.is_empty()));
        }
        assert!(
            state_problem(&HotkeysState::DesktopFileMissing)
                .is_some_and(|text| text.contains(&format!("{}.desktop", crate::APP_ID)))
        );
        assert_eq!(
            state_problem(&HotkeysState::Failed("no bus".into())).as_deref(),
            Some("no bus")
        );
    }
}
