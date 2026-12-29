//! What the app gives the feature crates' UI: its settings, the command dispatch, its windows. The
//! app installs one [`Host`] before any feature UI runs; the free functions here read it.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{App, Global};
use serde::de::DeserializeOwned;
use serde_json::Value;
use toolcrab_core::{Command, CommandError, Settings};

use crate::Presentation;

/// Runs a change on the settings.
pub type Update = fn(&mut App, &mut dyn FnMut(&mut Settings));

/// The app's side, as plain functions so the feature crates never name the app.
pub struct Host {
    /// The current settings.
    pub settings: fn(&App) -> &Settings,
    /// Logs the problems of a section read with its defaults, once until they change.
    pub log_problems: fn(&App, &str, Vec<String>),
    /// Changes the settings and saves them (no check, no apply: the caller applies).
    pub update: Update,
    /// The user's change of registry setting `name` from the Settings window: checked, stored
    /// and applied like `settings.set`; a refusal is logged.
    pub store: fn(&str, Value, &mut App),
    /// Runs a command through the feature registry; false (logged) when it fails.
    pub dispatch: fn(Command, &mut App) -> bool,
    /// As `dispatch`, with the command's answer or its refusal.
    pub ask: fn(Command, &mut App) -> Result<Value, CommandError>,
    /// Whether command `name`, sent from a panel (the popover, the island, the launcher window),
    /// closes the panels: the user's attention moves elsewhere (the app's one list).
    pub leaves_panels: fn(&str) -> bool,
    pub is_running: fn(&App, &str) -> bool,
    /// Opens a tool (a feature id) in the main window.
    pub show_tool: fn(&'static str, &mut App),
    /// Opens a settings page (its id) in the main window.
    pub show_settings: fn(&'static str, &mut App),
    /// Opens the launcher window in place of the popover and the island; an open one stays.
    pub open_launcher: fn(&mut App),
    /// Whether the main window is the active window; false when it is not open. Asks nothing
    /// of the window, so it can be read from any poll.
    pub main_window_active: fn(&App) -> bool,
    /// Closes the popover and the launcher window and collapses the island.
    pub close_panels: fn(&mut App),
    /// Where the config file is; `None` when unknown.
    pub config_path: fn(&App) -> Option<PathBuf>,
    /// Whether the settings at start came from the config file (or there was none yet); false
    /// when it failed to load, so the defaults in use are not the user's.
    pub loaded_at_start: fn(&App) -> bool,
    /// Whether the config file failed to load at start and the user has not said to start
    /// fresh yet: the defaults in use are not the user's, and nothing is saved.
    pub config_unread: fn(&App) -> bool,
    /// A section's width before it is first measured, at `presentation`; `island` is the
    /// width it asks for in the island (`None`: the island's usual width).
    pub expected_width: fn(Presentation, Option<f32>) -> f32,
    /// Registers the app's global hotkeys again as the settings give them now.
    pub rebind_hotkeys: fn(&mut App),
}

impl Global for Host {}

fn host(cx: &App) -> &Host {
    cx.global::<Host>()
}

pub fn settings(cx: &App) -> &Settings {
    (host(cx).settings)(cx)
}

pub fn loaded_at_start(cx: &App) -> bool {
    (host(cx).loaded_at_start)(cx)
}

pub fn config_unread(cx: &App) -> bool {
    (host(cx).config_unread)(cx)
}

/// Section `[id]` as `T`; a key that does not fit takes its default alone
/// ([`Settings::section_by_key`]), logged once until the problem changes.
pub fn section<T: DeserializeOwned + Default>(cx: &App, id: &str) -> T {
    let (value, problems) = read_section(settings(cx), id);
    (host(cx).log_problems)(cx, id, problems);
    value
}

/// `[id]` as `T` key by key, with one line to log per key that does not fit.
pub fn read_section<T: DeserializeOwned + Default>(
    settings: &Settings,
    id: &str,
) -> (T, Vec<String>) {
    let (value, errors) = settings.section_by_key(id);
    let problems = errors
        .iter()
        .map(|error| format!("{}; using its default", one_line(error)))
        .collect();
    (value, problems)
}

/// TOML errors span several lines; a log line keeps them on one.
fn one_line(error: &anyhow::Error) -> String {
    format!("{error:#}")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Changes the settings with `change` and saves them; the caller applies the change.
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let mut change = Some(change);
    let update = host(cx).update;
    update(cx, &mut |settings| {
        if let Some(change) = change.take() {
            change(settings);
        }
    });
}

pub fn store(name: &str, value: Value, cx: &mut App) {
    (host(cx).store)(name, value, cx)
}

pub fn dispatch(command: Command, cx: &mut App) -> bool {
    (host(cx).dispatch)(command, cx)
}

/// As [`dispatch`], with the command's answer or its refusal.
pub fn ask(command: Command, cx: &mut App) -> Result<Value, CommandError> {
    (host(cx).ask)(command, cx)
}

/// Runs `command` sent from a section shown in `from`: from a panel, not the main window, a command
/// of [`Host::leaves_panels`] that succeeds closes them. True on success.
pub fn dispatch_from(from: Presentation, command: Command, cx: &mut App) -> bool {
    let name = command.name.clone();
    run_from(from, &name, |cx| dispatch(command, cx), cx)
}

/// [`dispatch_from`] for a feature that does what command `name` does in its own way: `run` tells
/// whether it succeeded.
pub fn run_from(
    from: Presentation,
    name: &str,
    run: impl FnOnce(&mut App) -> bool,
    cx: &mut App,
) -> bool {
    let leaves = leaves_panel(from, name, cx);
    let succeeded = run(cx);
    if closes_after(leaves, succeeded) {
        close_panels(cx);
    }
    succeeded
}

/// Where a quick item's commands come from: it sits in the popover or the island.
pub const QUICK_STRIP: Presentation = Presentation::Popover;

/// [`dispatch_from`] for a quick item.
pub fn dispatch_from_quick(command: Command, cx: &mut App) -> bool {
    dispatch_from(QUICK_STRIP, command, cx)
}

/// Runs a command in the app; true when it succeeded (the app reports errors itself).
pub type Dispatch = Rc<dyn Fn(Command, &mut App) -> bool>;

/// [`dispatch_from`] as a value, for a section's views.
pub fn dispatcher(from: Presentation) -> Dispatch {
    Rc::new(move |command, cx| dispatch_from(from, command, cx))
}

/// Whether command `name` sent from `from` closes the panels ([`Host::leaves_panels`]).
pub fn leaves_panel(from: Presentation, name: &str, cx: &App) -> bool {
    leaves(from, name, host(cx).leaves_panels)
}

/// For a command that must run without the panels (the loupe samples the screen, a dictation
/// pastes into the app in front): closes them now when `name` sent from `from` leaves them,
/// before the caller runs it; true when they close.
pub fn close_before(from: Presentation, name: &str, cx: &mut App) -> bool {
    let leaves = leaves_panel(from, name, cx);
    if leaves {
        close_panels(cx);
    }
    leaves
}

fn leaves(from: Presentation, name: &str, listed: fn(&str) -> bool) -> bool {
    from != Presentation::Window && listed(name)
}

fn closes_after(leaves: bool, succeeded: bool) -> bool {
    leaves && succeeded
}

pub fn is_running(cx: &App, id: &str) -> bool {
    (host(cx).is_running)(cx, id)
}

pub fn show_tool(id: &'static str, cx: &mut App) {
    (host(cx).show_tool)(id, cx)
}

pub fn show_settings(page: &'static str, cx: &mut App) {
    (host(cx).show_settings)(page, cx)
}

pub fn open_launcher(cx: &mut App) {
    (host(cx).open_launcher)(cx)
}

pub fn main_window_active(cx: &App) -> bool {
    (host(cx).main_window_active)(cx)
}

pub fn close_panels(cx: &mut App) {
    (host(cx).close_panels)(cx)
}

pub fn config_path(cx: &App) -> Option<PathBuf> {
    (host(cx).config_path)(cx)
}

pub fn rebind_hotkeys(cx: &mut App) {
    (host(cx).rebind_hotkeys)(cx)
}

pub fn expected_width(cx: &App, presentation: Presentation, island: Option<f32>) -> f32 {
    (host(cx).expected_width)(presentation, island)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(name: &str) -> bool {
        name == "dictation.toggle"
    }

    fn closes(from: Presentation, name: &str, succeeded: bool) -> bool {
        closes_after(leaves(from, name, listed), succeeded)
    }

    #[test]
    fn a_listed_command_that_succeeds_closes_the_popover_and_the_island() {
        assert!(closes(Presentation::Popover, "dictation.toggle", true));
        assert!(closes(Presentation::Island, "dictation.toggle", true));
        assert!(closes(Presentation::Centre, "dictation.toggle", true));
    }

    #[test]
    fn an_unlisted_command_keeps_them_open() {
        for from in [Presentation::Popover, Presentation::Island] {
            assert!(!closes(from, "audio.volume", true), "{from:?}");
            assert!(!closes(from, "", true), "{from:?}: empty name");
            assert!(
                !closes(from, "dictation.toggle.x", true),
                "{from:?}: only the exact name"
            );
        }
    }

    #[test]
    fn a_failed_command_closes_nothing() {
        for from in [Presentation::Popover, Presentation::Island] {
            assert!(!closes(from, "dictation.toggle", false), "{from:?}");
        }
    }

    #[test]
    fn the_main_window_never_closes_anything() {
        assert!(!closes(Presentation::Window, "dictation.toggle", true));
        assert!(!leaves(Presentation::Window, "dictation.toggle", listed));
        assert!(
            leaves(Presentation::Island, "dictation.toggle", listed),
            "before the call"
        );
    }
}
