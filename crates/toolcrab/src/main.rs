//! Toolcrab entry. Without arguments: starts GPUI as a normal Dock app with a menu bar, loads
//! settings, starts features, the IPC socket and the update service, keeps the login entry in step,
//! opens the main window (with `--background`, the start at login, only when no tray icon came:
//! [`tray::open_window_without_icon`]), and toggles a popover under the tray icon on left click.
//! `--after-update` (the new version started by the old one) first waits for the old instance to
//! quit. `watch-removal` (macOS and Linux) is the removal watcher, which the system starts. With
//! other arguments: a CLI client of the running app (no GPUI, no tray icon).

#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod agent_hub;
mod agent_log;
mod agents;
mod app_log;
mod attention;
mod backdrop;
mod capture;
mod claude_bridge;
mod cli;
mod config_migrations;
mod crash;
mod doctor;
mod events;
mod features;
mod home;
mod ipc;
mod island;
mod language;
mod launcher_window;
mod login_item;
mod main_window;
mod mcp;
mod move_app;
mod panel_closing;
mod panel_commands;
mod panel_window;
mod permissions;
mod pill;
mod poll;
mod popover;
mod quick;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod removal_watcher;
mod settings;
mod settings_commands;
mod settings_window;
#[cfg(test)]
mod snapshot;
#[cfg(test)]
mod surfaces;
mod tabs;
mod theme;
mod tray;
mod ui_commands;
#[cfg(test)]
mod ui_contract;
mod uninstall;
mod update;
mod widgets;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, KeyBinding, Menu, MenuItem, OsAction, QuitMode, actions};
use toolcrab_ui::t;

use features::{Features, all_features, set_feature_enabled, start_features, toggle_feature};

pub use toolcrab_platform::APP_ID;

/// Set once GPUI runs; the CLI and `toolcrab mcp` never set it.
static APP_RUNS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this process is the app, not the CLI or `toolcrab mcp`. Only the app may ask the
/// window server: on macOS the first question checks the process in as a Dock app.
pub fn app_runs() -> bool {
    APP_RUNS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Decision record: `docs/adr/0072-start-and-quit-order.md`.
/// Decision record: `docs/adr/0075-windows-program-identity.md`.
fn main() {
    crash::install_hook();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(arg) = args.first().filter(|arg| claude_bridge::handles(arg)) {
        std::process::exit(claude_bridge::run(arg));
    }
    if args.first().is_some_and(|arg| arg == "mcp") {
        app_log::init_file();
        app_log::log_start(true);
        std::process::exit(mcp::run(&args[1..]));
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if removal_watcher::handles(&args) {
        app_log::init_file();
        removal_watcher::watch();
        std::process::exit(cli::EXIT_OK);
    }
    let Some(start) = cli::app_start(&args) else {
        app_log::init_stderr();
        toolcrab_platform::join_parent_console();
        std::process::exit(cli::run(&args));
    };
    app_log::init_file();
    app_log::log_start(false);
    crash::prune();
    crash::load();
    toolcrab_platform::drop_console_handles();
    toolcrab_platform::choose_display_backend();
    gpui_platform::application()
        .with_assets(toolcrab_ui::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            APP_RUNS.store(true, std::sync::atomic::Ordering::Relaxed);
            toolcrab_ui::i18n::init();
            #[cfg(target_os = "linux")]
            cx.set_app_identity(APP_ID, main_window::APP_NAME);
            gpui_component::init(cx);
            for ui in features::uis().iter() {
                ui.init(cx);
            }
            toolcrab_island::ui::init(cx);
            toolcrab_ui::sortable::init(cx);
            popover::init(cx);
            launcher_window::init(cx);
            main_window::init(cx);
            settings::init(cx);
            agent_log::init(cx);
            let listening = ipc::start_when_free(
                || ipc::start(cx),
                std::time::Instant::now,
                std::thread::sleep,
                ipc::free_wait(start),
            );
            if let Err(error) = listening {
                let (code, message) = match start {
                    cli::Start::Window | cli::Start::AfterUpdate => {
                        ipc::second_start_exit(&error, ipc::raise_running)
                    }
                    cli::Start::Background => ipc::second_start_exit(&error, || Ok(())),
                };
                if let Some(message) = message {
                    log::error!("{message}");
                }
                std::process::exit(code);
            }
            settings::finish_start(cx);
            let seen = toolcrab_platform::capabilities();
            start_features(cx);
            events::follow(cx);
            give_back_app_volumes();
            tray::start(seen, cx);
            attention::watch_permission(cx);
            attention::watch(cx);
            start_menus(cx);
            start_reopen(cx);
            login_item::apply_at_start(cx);
            login_item::watch(cx);
            keep_removal_watcher();
            update::start(cx);
            app_log::log_session(cx);
            if start == cli::Start::Background {
                tray::open_window_without_icon(cx);
            } else {
                main_window::raise_or_open(cx);
                move_app::offer_at_start(cx);
            }
        });
}

/// Gives back the volumes of other apps that an earlier run left changed, on a thread of its own.
fn give_back_app_volumes() {
    if !toolcrab_platform::app_volumes_left() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("toolcrab-volumes-back".into())
        .spawn(|| {
            if let Err(error) = toolcrab_platform::give_back_app_volumes() {
                log::error!("cannot give back the changed app volumes: {error:#}");
            }
        });
    if let Err(error) = spawned {
        log::error!("cannot give back the changed app volumes: {error}");
    }
}

/// Brings the removal watcher in line with this copy of Toolcrab, on a thread of its own. A failure
/// is only logged. Nothing on Windows, which has no watcher.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
fn keep_removal_watcher() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let spawned = std::thread::Builder::new()
            .name("toolcrab-removal-watcher".into())
            .spawn(|| {
                if let Err(error) = removal_watcher::upkeep::renew() {
                    log::error!("removal watcher: not brought up to date: {error:#}");
                }
            });
        if let Err(error) = spawned {
            log::error!("removal watcher: not brought up to date: {error}");
        }
    }
}

actions!(
    toolcrab,
    [
        /// Open the main window in Settings mode.
        OpenSettings,
        /// Hide all of Toolcrab's windows except the island.
        Hide,
        /// Hide the other apps.
        HideOthers,
        /// Show the other apps again.
        ShowAll,
        /// Quit Toolcrab.
        Quit,
    ]
);

/// The menu bar: the app menu, Edit (for the text fields) and Window (the main window's
/// actions), in the current language. The app menu's own title is the app's name.
fn app_menus() -> Vec<Menu> {
    use gpui_component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
    vec![
        Menu::new("Toolcrab").items([
            MenuItem::action(t!("menus.app.settings"), OpenSettings),
            MenuItem::separator(),
            MenuItem::action(t!("menus.app.hide"), Hide),
            MenuItem::action(t!("menus.app.hide_others"), HideOthers),
            MenuItem::action(t!("menus.app.show_all"), ShowAll),
            MenuItem::separator(),
            MenuItem::action(t!("menus.app.quit"), Quit),
        ]),
        Menu::new(t!("menus.edit.title")).items([
            MenuItem::os_action(t!("menus.edit.undo"), Undo, OsAction::Undo),
            MenuItem::os_action(t!("menus.edit.redo"), Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action(t!("menus.edit.cut"), Cut, OsAction::Cut),
            MenuItem::os_action(t!("menus.edit.copy"), Copy, OsAction::Copy),
            MenuItem::os_action(t!("menus.edit.paste"), Paste, OsAction::Paste),
            MenuItem::os_action(t!("menus.edit.select_all"), SelectAll, OsAction::SelectAll),
        ]),
        Menu::new(t!("menus.window.title")).items([
            MenuItem::action(t!("menus.window.minimize"), main_window::Minimize),
            MenuItem::action(t!("menus.window.close"), main_window::CloseWindow),
        ]),
    ]
}

/// Sets the menu bar and the tray menu again in the current language (after a change of it).
pub fn retitle_menus(cx: &mut App) {
    cx.set_menus(app_menus());
    tray::update_menu(cx);
}

/// Sets the menu bar and the keys of its app-wide items.
fn start_menus(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(toolcrab_ui::primary!(","), OpenSettings, None),
        KeyBinding::new(toolcrab_ui::primary!("h"), Hide, None),
        KeyBinding::new(toolcrab_ui::primary!("alt-h"), HideOthers, None),
        KeyBinding::new(toolcrab_ui::primary!("q"), Quit, None),
    ]);
    cx.on_action(|_: &OpenSettings, cx| main_window::show_last_settings(cx));
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus(app_menus());
}

/// Opens the main window when the running app is opened again (Dock icon, Finder, `open`).
fn start_reopen(cx: &mut App) {
    let (sender, mut reopens) = mpsc::unbounded::<()>();
    let handler = Box::new(move || {
        let _ = sender.unbounded_send(());
    });
    if let Err(error) = toolcrab_platform::on_reopen(handler) {
        if !toolcrab_platform::is_unsupported(&error) {
            log::warn!("reopening: {error:#}");
        }
        return;
    }
    cx.spawn(async move |cx| {
        while reopens.next().await.is_some() {
            cx.update(main_window::raise_or_open);
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_bar_reads_english_and_keeps_the_app_name_as_its_first_title() {
        let menus = app_menus();
        let names: Vec<String> = menus.iter().map(|menu| menu.name.to_string()).collect();
        assert_eq!(names, ["Toolcrab", "Edit", "Window"]);
        assert_eq!(menus[0].items.len(), 7);
        assert_eq!(menus[1].items.len(), 7);
        assert_eq!(menus[2].items.len(), 2);
    }
}
