//! Toolcrab entry. Without arguments: starts GPUI as a normal Dock app with a menu bar, loads
//! settings, starts features and the IPC socket, opens the main window, and toggles a popover
//! under the tray icon on left click. With arguments: a CLI client of the running app (no
//! GPUI, no tray icon).

mod agent_log;
mod attention;
mod capture;
mod cli;
mod color;
mod home;
mod homebrew;
mod ipc;
mod island;
mod language;
mod main_window;
mod mcp;
mod media;
mod monitor;
mod poll;
mod popover;
mod processes;
mod quick;
mod settings;
mod settings_commands;
mod settings_window;
mod tabs;
mod theme;
mod timer;
mod ui_commands;
mod widgets;

use futures::StreamExt;
use futures::channel::mpsc;
use futures::channel::mpsc::UnboundedSender;
use gpui::{App, Entity, Global, KeyBinding, Menu, MenuItem, OsAction, QuitMode, actions};
use toolcrab_audio::ui::AudioModel;
use toolcrab_audio::{AudioFeature, AudioHandle, AudioSettings, SortMode};
use toolcrab_clipboard::ui::ClipboardModel;
use toolcrab_clipboard::{ClipboardFeature, ClipboardHandle, ClipboardSettings};
use toolcrab_core::{Command, Feature, Registry};
use toolcrab_ui::t;

use settings_window::SettingsPage;
use toolcrab_platform::{
    Hotkey, HotkeyRegistration, ScreenRect, TrayButton, TrayEvent, TrayMenuItem,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "mcp") {
        std::process::exit(mcp::run(&args[1..]));
    }
    if !args.is_empty() {
        std::process::exit(cli::run(&args));
    }
    gpui_platform::application()
        .with_assets(toolcrab_ui::Assets)
        // Closing the main window leaves the app running with its tray icon and island.
        .with_quit_mode(QuitMode::Explicit)
        .run(|cx: &mut App| {
            toolcrab_ui::i18n::init();
            gpui_component::init(cx);
            // After gpui-component, so the clipboard's key bindings win over the search field's.
            toolcrab_clipboard::ui::init(cx);
            toolcrab_audio::ui::init(cx);
            toolcrab_island::ui::init(cx);
            toolcrab_ui::sortable::init(cx);
            popover::init(cx);
            main_window::init(cx);
            settings::init(cx);
            // The socket goes first: it is how a second instance notices the first one, before
            // it starts a second clipboard watcher. Commands are only handled once this
            // callback returns, when the features below exist.
            if let Err(error) = ipc::start(cx) {
                eprintln!("toolcrab: {error:#}");
                // Nothing is started yet, so a plain exit is clean and gives scripts a status.
                std::process::exit(1);
            }
            start_features(cx);
            if let Err(error) = start_tray(cx) {
                eprintln!("toolcrab: {error:#}");
                cx.quit();
            }
            start_menus(cx);
            start_reopen(cx);
            main_window::raise_or_open(cx);
        });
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
    if let Some(tray) = cx.try_global::<TrayIcon>()
        && let Err(error) = tray.0.retitle(&tray_menu())
    {
        eprintln!("toolcrab: {error:#}");
    }
}

/// Sets the menu bar and the keys of its app-wide items.
fn start_menus(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-q", Quit, None),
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
        eprintln!("toolcrab: {error:#}");
        return;
    }
    cx.spawn(async move |cx| {
        while reopens.next().await.is_some() {
            cx.update(main_window::raise_or_open);
        }
    })
    .detach();
}

/// All features, kept for the app's lifetime so a settings change can re-sync them.
struct Features(Registry);

impl Global for Features {}

/// Every feature of the app, constructed but not started (constructing one is cheap), plus
/// what their UI needs. The app registers these; `toolcrab mcp` reads their command specs.
struct AppFeatures {
    features: Vec<Box<dyn Feature>>,
    clipboard: ClipboardHandle,
    audio: AudioHandle,
    awake: toolcrab_awake::AwakeHandle,
    color: toolcrab_color::ColorHandle,
    monitor: toolcrab_monitor::MonitorHandle,
    processes: toolcrab_processes::ProcessesHandle,
    homebrew: toolcrab_homebrew::HomebrewHandle,
    timer: toolcrab_timer::TimerHandle,
    /// Where the features post closed-island notices and activities.
    notifier: toolcrab_core::notice::Notifier,
}

fn all_features() -> AppFeatures {
    let notifier = toolcrab_core::notice::Notifier::default();
    let clipboard = ClipboardFeature::default().with_notifier(notifier.clone());
    let audio = AudioFeature::default().with_notifier(notifier.clone());
    let awake = toolcrab_awake::AwakeFeature::default().with_notifier(notifier.clone());
    let color = toolcrab_color::ColorFeature::default().with_notifier(notifier.clone());
    let monitor = toolcrab_monitor::MonitorFeature::default();
    let processes = toolcrab_processes::ProcessesFeature::default();
    let homebrew = toolcrab_homebrew::HomebrewFeature::default();
    let timer = toolcrab_timer::TimerFeature::default().with_notifier(notifier.clone());
    AppFeatures {
        timer: timer.timer_handle(),
        monitor: monitor.monitor_handle(),
        processes: processes.processes_handle(),
        homebrew: homebrew.homebrew_handle(),
        color: color.color_handle(),
        notifier: notifier.clone(),
        clipboard: clipboard.clipboard_handle(),
        audio: audio.audio_handle(),
        awake: awake.awake_handle(),
        features: vec![
            Box::new(clipboard),
            Box::new(audio),
            Box::new(toolcrab_island::IslandFeature::new(notifier)),
            Box::new(awake),
            Box::new(color),
            Box::new(monitor),
            Box::new(processes),
            Box::new(homebrew),
            Box::new(timer),
            Box::new(media::MediaFeature::default()),
        ],
    }
}

/// The keep-awake state, for its quick-strip button.
struct AwakeUi(toolcrab_awake::AwakeHandle);

impl Global for AwakeUi {}

/// The clipboard history as a GPUI entity, for the popover section.
#[derive(Clone)]
struct ClipboardUi(Entity<ClipboardModel>);

impl Global for ClipboardUi {}

/// The app list of the audio feature as a GPUI entity, for the mixer section and settings.
struct AudioUi(Entity<AudioModel>);

impl Global for AudioUi {}

/// Registers every feature, starts the enabled ones and stops them all when the app quits.
fn start_features(cx: &mut App) {
    let AppFeatures {
        features,
        clipboard,
        audio,
        awake,
        color,
        monitor,
        processes,
        homebrew,
        timer,
        notifier,
    } = all_features();
    let model = toolcrab_timer::ui::TimerModel::new(timer, cx);
    cx.set_global(timer::TimerUi(model));
    timer::apply(cx);
    let model = toolcrab_monitor::ui::MonitorModel::new(monitor, cx);
    cx.set_global(monitor::MonitorUi(model));
    monitor::apply(cx);
    let model = toolcrab_processes::ui::ProcessesModel::new(processes, cx);
    cx.set_global(processes::ProcessesUi(model));
    processes::apply(cx);
    let model = toolcrab_homebrew::ui::HomebrewModel::new(homebrew, cx);
    cx.set_global(homebrew::HomebrewUi(model));
    homebrew::apply(cx);
    cx.set_global(island::Notices(notifier));
    let model = toolcrab_color::ui::ColorModel::new(color, cx);
    cx.set_global(color::ColorUi(model));
    color::apply(cx);
    cx.set_global(AwakeUi(awake));
    let clipboard_config = clipboard_settings(cx);
    clipboard.set_app_rules(clipboard_config.app_rules());
    clipboard.set_secret_settings(clipboard_config.secret_settings());
    watch_app_rules(&clipboard, cx);
    // Created before the first sync so the models also hear about the initial load.
    let model = ClipboardModel::new(clipboard, cx);
    model.update(cx, |model, cx| {
        model.set_paste_on_select(clipboard_config.paste_on_select);
        model.set_privacy(clipboard_config.privacy, cx);
        model.set_on_privacy_change(std::rc::Rc::new(save_privacy));
    });
    cx.set_global(ClipboardUi(model));
    let model = AudioModel::new(audio, cx);
    let audio_config = audio_settings(cx);
    model.update(cx, |model, cx| {
        model.set_sort_mode(audio_config.sort_mode(), cx);
        model.set_on_sort_change(std::rc::Rc::new(save_sort_mode));
        model.set_manual_order(audio_config.order, cx);
        model.set_on_order_change(std::rc::Rc::new(save_mixer_order));
    });
    cx.set_global(AudioUi(model));
    let mut registry = Registry::default();
    for feature in features {
        registry.register(feature);
    }
    let settings = settings::get(cx);
    let notch = island::has_notch();
    for (_, error) in registry.sync(&|id| island::feature_enabled(settings, id, notch)) {
        eprintln!("toolcrab: {error:#}");
    }
    cx.set_global(Features(registry));
    island::sync(cx);
    cx.on_app_quit(|cx| {
        cx.global_mut::<Features>().0.sync(&|_| false);
        async {}
    })
    .detach();
}

/// Runs a command for the UI through the registry. Errors are printed; true on success.
fn dispatch(command: Command, cx: &mut App) -> bool {
    match cx.global_mut::<Features>().0.dispatch(command) {
        Ok(_) => true,
        Err(error) => {
            eprintln!("toolcrab: {}", error.message);
            false
        }
    }
}

/// Turns a feature on or off (the Modules page, `settings.set features.<id>`): saves
/// `[features]`, re-syncs the registry and redraws. When `id` fails to start it is saved as
/// off and the error says why; other features the sync retried and that failed again are only
/// logged.
fn set_feature_enabled(id: &str, enabled: bool, cx: &mut App) -> Result<(), String> {
    settings::update(cx, |settings| {
        settings.features.insert(id.to_string(), enabled);
    });
    let settings = settings::get(cx).clone();
    let notch = island::has_notch();
    let errors = cx
        .global_mut::<Features>()
        .0
        .sync(&|feature| island::feature_enabled(&settings, feature, notch));
    let mut own = None;
    for (feature, error) in errors {
        if feature == id {
            own = Some(error);
        } else {
            eprintln!("toolcrab: {error:#}");
        }
    }
    let result = match own {
        Some(error) => {
            settings::update(cx, |settings| {
                settings.features.insert(id.to_string(), false);
            });
            Err(format!("{error:#}"))
        }
        None => Ok(()),
    };
    island::sync(cx);
    cx.refresh_windows();
    result
}

/// The Modules page's switch: `set_feature_enabled`, with an alert when the feature fails.
fn toggle_feature(id: &'static str, enabled: bool, cx: &mut App) {
    if let Err(detail) = set_feature_enabled(id, enabled, cx) {
        // The switch is changed inside the main window's own event handling; the alert
        // needs that window, so it waits until the handling is over.
        cx.defer(move |cx| {
            main_window::show_error(&t!("main_window.error.feature_start"), &detail, cx)
        });
    }
}

/// What happened on the tray icon or the hotkey.
enum AppEvent {
    Tray(TrayEvent),
    Hotkey,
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

/// Creates the tray icon (with its right-click menu), registers the clipboard hotkey and starts
/// a foreground task that toggles the popover on a left click (last section shown) or a hotkey
/// press (the clipboard section).
fn start_tray(cx: &mut App) -> anyhow::Result<()> {
    // The tray and hotkey callbacks run inside AppKit event handling, where GPUI's `cx` is not
    // available, so they travel to a GPUI task through a channel.
    let (sender, mut events) = mpsc::unbounded::<AppEvent>();
    let tray_sender = sender.clone();
    let tray = toolcrab_platform::create_tray(
        tray_menu(),
        Box::new(move |event| {
            let _ = tray_sender.unbounded_send(AppEvent::Tray(event));
        }),
    )?;
    cx.set_global(TrayIcon(tray));
    let island_hotkey = register_island_hotkey(cx, sender.clone());
    let hotkey = register_clipboard_hotkey(cx, sender);

    cx.spawn(async move |cx| {
        let _hotkey = hotkey;
        let _island_hotkey = island_hotkey;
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
                        MENU_SETTINGS => main_window::show_settings(SettingsPage::General, cx),
                        MENU_QUIT => cx.quit(),
                        _ => {}
                    });
                    continue;
                }
                AppEvent::Hotkey => (
                    cx.update(|cx| tray_anchor(cx)),
                    Some(popover::CLIPBOARD_SECTION),
                ),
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
fn tray_anchor(cx: &App) -> ScreenRect {
    cx.try_global::<TrayIcon>()
        .and_then(|tray| tray.0.anchor())
        .unwrap_or(ScreenRect {
            x: f64::from(u32::MAX),
            y: 0.0,
            width: 0.0,
            height: 24.0,
        })
}

/// Saves `[clipboard] paste_on_select` (keeping the section's other keys) and applies it.
fn set_paste_on_select(on: bool, cx: &mut App) {
    settings::update(cx, |settings| {
        settings.set_key("clipboard", "paste_on_select", on)
    });
    apply_paste_on_select(cx);
}

/// Tells the popover the saved `[clipboard] paste_on_select`.
fn apply_paste_on_select(cx: &mut App) {
    let on = clipboard_settings(cx).paste_on_select;
    let model = cx.global::<ClipboardUi>().0.clone();
    model.update(cx, |model, _| model.set_paste_on_select(on));
}

/// Saves `[clipboard] privacy` and applies it to every history view.
fn set_privacy(on: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key("clipboard", "privacy", on));
    apply_privacy(cx);
}

/// Gives every history view the saved `[clipboard] privacy`.
fn apply_privacy(cx: &mut App) {
    let on = clipboard_settings(cx).privacy;
    let model = cx.global::<ClipboardUi>().0.clone();
    model.update(cx, |model, cx| model.set_privacy(on, cx));
    cx.refresh_windows();
}

/// Saves `[clipboard] privacy` after the model has it; redraws the settings page's switch.
fn save_privacy(on: bool, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key("clipboard", "privacy", on));
    cx.refresh_windows();
}

/// Saves `[clipboard] passwords` and applies it to the next copy.
fn set_password_mode(mode: toolcrab_clipboard::service::PasswordMode, cx: &mut App) {
    settings::update(cx, |settings| {
        settings.set_key("clipboard", "passwords", mode.as_config())
    });
    apply_secret_settings(cx);
}

/// Saves `[clipboard] password_signal` and applies it.
fn set_password_signal(on: bool, cx: &mut App) {
    settings::update(cx, |settings| {
        settings.set_key("clipboard", "password_signal", on)
    });
    apply_secret_settings(cx);
}

/// Gives the clipboard the saved password mode and signal.
fn apply_secret_settings(cx: &mut App) {
    let secret = clipboard_settings(cx).secret_settings();
    let model = cx.global::<ClipboardUi>().0.clone();
    model.update(cx, |model, cx| {
        model.handle().set_secret_settings(secret);
        cx.notify();
    });
    cx.refresh_windows();
}

/// Saves each change of a clipboard app rule (from the UI or a command) to
/// `[clipboard.apps]`, then fetches the app's look and redraws.
fn watch_app_rules(clipboard: &ClipboardHandle, cx: &mut App) {
    let (sender, mut changes) = mpsc::unbounded();
    clipboard.on_app_rule_change(move |app, rule| {
        let _ = sender.unbounded_send((app.to_string(), rule));
    });
    cx.spawn(async move |cx| {
        while let Some((app, rule)) = changes.next().await {
            cx.update(|cx| {
                settings::update(cx, |settings| {
                    toolcrab_clipboard::save_app_rule(settings, &app, rule)
                });
                if let Some(ClipboardUi(model)) = cx.try_global::<ClipboardUi>().cloned() {
                    model.update(cx, |model, cx| model.load_looks(cx));
                }
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

/// The `[audio]` section, or its defaults (with a message) when it is broken.
fn audio_settings(cx: &App) -> AudioSettings {
    settings::get(cx)
        .section::<AudioSettings>("audio")
        .unwrap_or_else(|error| {
            let message = format!("{error:#}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!("toolcrab: {message}; using audio defaults");
            AudioSettings::default()
        })
}

/// Saves `[audio] sort` (keeping the section's other keys).
fn save_sort_mode(mode: SortMode, cx: &mut App) {
    settings::update(cx, |settings| {
        settings.set_key("audio", "sort", mode.as_config())
    });
}

fn save_mixer_order(order: Vec<String>, cx: &mut App) {
    settings::update(cx, |settings| settings.set_key("audio", "order", order));
}

/// Goes back to the automatic mixer order: clears `[audio] order` and re-sorts at once.
fn reset_mixer_order(cx: &mut App) {
    save_mixer_order(Vec::new(), cx);
    apply_mixer_order(cx);
}

/// Gives the mixer the saved `[audio] order`.
fn apply_mixer_order(cx: &mut App) {
    let order = audio_settings(cx).order;
    let model = cx.global::<AudioUi>().0.clone();
    model.update(cx, |model, cx| model.set_manual_order(order, cx));
}

/// Sets the sort mode from the Audio settings page: saves it and re-sorts an open mixer.
fn set_sort_mode(mode: SortMode, cx: &mut App) {
    save_sort_mode(mode, cx);
    apply_sort_mode(cx);
}

/// Gives the mixer the saved `[audio] sort`.
fn apply_sort_mode(cx: &mut App) {
    let mode = audio_settings(cx).sort_mode();
    let model = cx.global::<AudioUi>().0.clone();
    model.update(cx, |model, cx| model.set_sort_mode(mode, cx));
}

/// The `[clipboard]` section, or its defaults (with a message) when it is broken.
fn clipboard_settings(cx: &App) -> ClipboardSettings {
    clipboard_settings_of(settings::get(cx))
}

/// `[clipboard]` with each key that does not fit at its default, so one bad key never drops
/// the app rules; each bad key is one line on stderr.
fn clipboard_settings_of(settings: &toolcrab_core::Settings) -> ClipboardSettings {
    let (section, errors) = settings.section_by_key::<ClipboardSettings>("clipboard");
    for error in errors {
        // TOML errors span several lines; keep the message on one.
        let message = format!("{error:#}")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        eprintln!("toolcrab: {message}; using its default");
    }
    section
}

/// Registers `[island] hotkey` (none by default), like the clipboard hotkey.
fn register_island_hotkey(
    cx: &App,
    sender: UnboundedSender<AppEvent>,
) -> Option<Box<dyn HotkeyRegistration>> {
    let text = island::island_settings(cx).hotkey;
    let hotkey = match Hotkey::parse(&text) {
        Ok(Some(hotkey)) => hotkey,
        Ok(None) => return None,
        Err(problem) => {
            eprintln!("toolcrab: no island hotkey: {problem}");
            return None;
        }
    };
    let on_press = Box::new(move || {
        let _ = sender.unbounded_send(AppEvent::IslandHotkey);
    });
    match toolcrab_platform::register_hotkey(hotkey, on_press) {
        Ok(registration) => Some(registration),
        Err(error) => {
            eprintln!("toolcrab: no island hotkey `{text}`: {error:#}");
            None
        }
    }
}

/// Registers `[clipboard] hotkey`. An empty value means no hotkey; a bad or taken one is
/// reported in one line and the app runs without it.
fn register_clipboard_hotkey(
    cx: &App,
    sender: UnboundedSender<AppEvent>,
) -> Option<Box<dyn HotkeyRegistration>> {
    let text = clipboard_settings(cx).hotkey;
    let hotkey = match Hotkey::parse(&text) {
        Ok(Some(hotkey)) => hotkey,
        Ok(None) => return None,
        Err(problem) => {
            eprintln!("toolcrab: no clipboard hotkey: {problem}");
            return None;
        }
    };
    let on_press = Box::new(move || {
        let _ = sender.unbounded_send(AppEvent::Hotkey);
    });
    match toolcrab_platform::register_hotkey(hotkey, on_press) {
        Ok(registration) => Some(registration),
        Err(error) => {
            eprintln!("toolcrab: no clipboard hotkey `{text}`: {error:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clipboard_of(text: &str) -> ClipboardSettings {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = toolcrab_core::testing::TempDir::new(&format!("clipboard-section-{number}"));
        std::fs::write(dir.join("config.toml"), text).unwrap();
        clipboard_settings_of(&toolcrab_core::Settings::load(&dir.join("config.toml")).unwrap())
    }

    #[test]
    fn a_wrong_clipboard_key_takes_its_default_alone_and_keeps_the_app_rules() {
        let rules = "[clipboard.apps]\n\"com.1password.1password\" = \"never\"\n\"com.b\" = \"passwords\"\n";
        for bad in [
            "privacy = \"on\"",
            "hotkey = 5",
            "paste_on_select = \"yes\"",
            "password_signal = []",
            "passwords = false",
        ] {
            let read = clipboard_of(&format!("[clipboard]\nhistory_size = 7\n{bad}\n{rules}"));
            assert_eq!(read.apps.len(), 2, "{bad}");
            assert_eq!(read.apps["com.1password.1password"], "never", "{bad}");
            assert_eq!(read.app_rules().len(), 2, "{bad}");
        }
        let read = clipboard_of(&format!(
            "[clipboard]\nprivacy = \"on\"\nhotkey = \"cmd+k\"\npaste_on_select = false\n{rules}"
        ));
        let defaults = ClipboardSettings::default();
        assert_eq!(
            read.privacy, defaults.privacy,
            "the bad key alone is the default"
        );
        assert_eq!(read.hotkey, "cmd+k");
        assert!(!read.paste_on_select);
    }

    #[test]
    fn several_wrong_clipboard_keys_and_a_wrong_rules_table_fall_back_one_by_one() {
        let read = clipboard_of(
            "[clipboard]\nprivacy = 1\nhotkey = 2\npassword_signal = false\napps = \"never\"\n",
        );
        let defaults = ClipboardSettings::default();
        assert_eq!(read.privacy, defaults.privacy);
        assert_eq!(read.hotkey, defaults.hotkey);
        assert!(read.apps.is_empty(), "the rules themselves are the bad key");
        assert!(!read.password_signal, "a good key next to bad ones is kept");
        assert!(clipboard_of("[clipboard]\nprivacy = true\n").privacy);
        assert_eq!(clipboard_of(""), defaults, "no section");
        assert_eq!(clipboard_of("clipboard = 3\n"), defaults, "not a table");
    }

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
