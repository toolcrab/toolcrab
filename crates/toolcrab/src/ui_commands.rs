//! Commands for what the user does with the app's own windows: open and close the island, the
//! menu-bar popover and the launcher window, show a tool or a settings page in the main window or
//! close it, edit the widget panels by name and position, list what the attention indicator shows,
//! and quit the app. Each reuses the action the UI runs; a widget change is stored through
//! [`settings_commands::change`], so it is checked and applied like `settings.set` of the same key.

use gpui::App;
use serde_json::{Value, json};
use toolcrab_core::setting;
use toolcrab_core::{
    Caller, Command, CommandError, CommandSpec, Effect, ErrorCode, LogArgs, validate_args,
};
use toolcrab_island::service::machine::Phase;
use toolcrab_platform::{Capabilities, Capability};
use toolcrab_ui::sortable::merge_shown;

use crate::settings_window::SettingsPage;
use crate::widgets::{self, Edit, Place, Widget};
use crate::{island, launcher_window, main_window, popover, settings_commands};

pub const ISLAND_OPEN: &str = "island.open";
pub const ISLAND_CLOSE: &str = "island.close";
pub const ISLAND_STATUS: &str = "island.status";
pub const POPOVER_OPEN: &str = "popover.open";
pub const POPOVER_CLOSE: &str = "popover.close";
pub const LAUNCHER_WINDOW_OPEN: &str = "launcher_window.open";
pub const LAUNCHER_WINDOW_CLOSE: &str = "launcher_window.close";
pub const WINDOW_OPEN: &str = "window.open";
pub const WINDOW_CLOSE: &str = "window.close";
pub const ATTENTION_LIST: &str = "attention.list";
pub const APP_QUIT: &str = "app.quit";
/// The windows `window.close` knows: the main window (its Tools and Settings modes are one
/// window; the popover and the island have their own close commands).
const WINDOWS: [&str; 1] = ["main"];
pub const WIDGETS_LIST: &str = "widgets.list";
pub const WIDGETS_ADD: &str = "widgets.add";
pub const WIDGETS_REMOVE: &str = "widgets.remove";
pub const WIDGETS_MOVE: &str = "widgets.move";
pub const WIDGETS_WIDE: &str = "widgets.wide";

/// The specs of these commands where the session offers `capabilities`, for the command list
/// and the MCP tools: neither a command nor a word of an argument (a tab, a place, a widget, a
/// page) of what it lacks.
pub(crate) fn specs_on(capabilities: &Capabilities) -> Vec<CommandSpec> {
    let island_needs = crate::features::needs(toolcrab_island::ID);
    let sections: Vec<&str> = popover::section_ids()
        .into_iter()
        .filter(|id| capabilities.offers(crate::features::needs(id)))
        .collect();
    let section = |what: &str| {
        json!({
            "type": "string",
            "enum": sections,
            "description": what,
        })
    };
    let places: Vec<&str> = [Place::Island, Place::Home]
        .into_iter()
        .filter(|place| *place != Place::Island || capabilities.offers(island_needs))
        .map(Place::name)
        .collect();
    let place = json!({
        "type": "string",
        "enum": places,
        "description": "The island's widget panel or the one on the main window's Home.",
    });
    let widget = json!({
        "type": "string",
        "enum": offered_widgets(Widget::all(), capabilities)
            .into_iter()
            .map(Widget::name)
            .collect::<Vec<_>>(),
        "description": "The widget's id.",
    });
    let widget_spec = |name: &str, description: &str, effect, extra: Option<(&str, Value)>| {
        let mut params = json!({
            "type": "object",
            "properties": { "place": place, "widget": widget },
            "required": ["place", "widget"],
            "x-positional": ["place", "widget"],
        });
        if let Some((key, schema)) = extra {
            params["properties"][key] = schema;
            params["required"]
                .as_array_mut()
                .expect("a list")
                .push(json!(key));
            params["x-positional"]
                .as_array_mut()
                .expect("a list")
                .push(json!(key));
        }
        CommandSpec {
            name: name.into(),
            description: description.into(),
            params,
            effect,
            rules: Default::default(),
        }
        .logs(LogArgs::All)
    };
    let mut tools = vec!["home"];
    tools.extend(&sections);
    let specs = vec![
        CommandSpec {
            name: ISLAND_OPEN.into(),
            description:
                "Open the island as its hotkey does. It opens on one of its tabs if named. \
                          Fails while the island is off or cannot be shown."
                    .into(),
            params: json!({
                "type": "object",
                "properties": { "section": section("The tab to show (see island.status).") },
                "x-positional": ["section"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec::without_params(
            ISLAND_CLOSE,
            "Close the open island, like Esc.",
            Effect::Idempotent,
        )
        .logs(LogArgs::All),
        CommandSpec::without_params(
            ISLAND_STATUS,
            "Show whether the island is closed, peeking or open. Also the tab it shows while \
             open, and the tabs it has.",
            Effect::ReadOnly,
        ),
        CommandSpec {
            name: POPOVER_OPEN.into(),
            description: toolcrab_ui::i18n::english(
                "Open the menu-bar panel, like a click on the tray icon. It opens under the tray \
                 icon, on one of its tabs if named (else the tab shown last).",
                "Open the %{tray} panel, like a click on the tray icon. It opens under the tray \
                 icon, on one of its tabs if named (else the tab shown last).",
            )
            .into(),
            params: json!({
                "type": "object",
                "properties": { "section": section("The tab to show; its feature must run.") },
                "x-positional": ["section"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec::without_params(
            POPOVER_CLOSE,
            toolcrab_ui::i18n::english("Close the menu-bar panel.", "Close the %{tray} panel."),
            Effect::Idempotent,
        )
        .logs(LogArgs::All),
        CommandSpec::without_params(
            LAUNCHER_WINDOW_OPEN,
            "Open the launcher window, as its hotkey does. It shows in the centre of the screen, \
             where the user finds an app or an action; opening it starts neither. Fails while \
             the Launcher module is off.",
            Effect::Idempotent,
        )
        .logs(LogArgs::All),
        CommandSpec::without_params(
            LAUNCHER_WINDOW_CLOSE,
            "Close the launcher window.",
            Effect::Idempotent,
        )
        .logs(LogArgs::All),
        CommandSpec {
            name: WINDOW_OPEN.into(),
            description:
                "Open the main window on a tool or a settings page. It comes to the front. The \
                          tool is Home or a running feature's tool; with neither, the window shows \
                          as it was."
                    .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "tool": { "type": "string", "enum": tools, "description": "The tool to show." },
                    "page": {
                        "type": "string",
                        "enum": SettingsPage::listed(&Default::default(), capabilities)
                            .into_iter()
                            .map(SettingsPage::id)
                            .collect::<Vec<_>>(),
                        "description": "The settings page to show (instead of a tool).",
                    },
                },
                "x-positional": ["tool"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec {
            name: WINDOW_CLOSE.into(),
            description: "Close the main window, like its close button. Toolcrab keeps running in \
                          the menu bar or tray. Settings are part of the main window. Use popover.close \
                          or island.close for those."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "window": {
                        "type": "string",
                        "enum": WINDOWS,
                        "description": "The window to close (main, the default).",
                    },
                },
                "x-positional": ["window"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::All),
        CommandSpec::without_params(
            ATTENTION_LIST,
            "List what the attention indicator shows now. Its items are Homebrew updates or a \
             failed check, Toolcrab updates, a paused or failed dictation, copies that look \
             like passwords, the missing Accessibility permission, or a settings file that \
             failed to load. Each item \
             comes with a stable id, its source, severity, count and English text. An empty \
             list when nothing needs attention.",
            Effect::ReadOnly,
        ),
        CommandSpec {
            name: WIDGETS_LIST.into(),
            description:
                "List the widgets of a panel in order. For each: its position (1 = first), full \
                          width or not, and whether it shows and why not. Also what can be added."
                    .into(),
            params: json!({
                "type": "object",
                "properties": { "place": place },
                "required": ["place"],
                "x-positional": ["place"],
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        },
        widget_spec(
            WIDGETS_ADD,
            "Add a widget at the end of a panel, at half width. Refused when it is there already \
             or the island's panel has no room.",
            Effect::Idempotent,
            None,
        ),
        widget_spec(
            WIDGETS_REMOVE,
            "Take a widget off a panel.",
            Effect::Idempotent,
            None,
        ),
        widget_spec(
            WIDGETS_MOVE,
            "Move a widget to a position of the panel's list (1 = first). Refused when it would \
             push a shown widget out of the island's panel.",
            Effect::Idempotent,
            Some((
                "position",
                json!({ "type": "integer", "minimum": 1, "description": "1 = first." }),
            )),
        ),
        widget_spec(
            WIDGETS_WIDE,
            "Show a widget full width (on) or half width (off). Refused when full width would \
             push a widget out of the island's panel.",
            Effect::Idempotent,
            Some((
                "on",
                json!({ "type": "boolean", "description": "True: full width; false: half." }),
            )),
        ),
        CommandSpec::without_params(
            APP_QUIT,
            "Quit Toolcrab. Only the user may run it, never an agent.",
            Effect::Destructive,
        )
        .logs(LogArgs::All)
        .user_only(),
    ];
    specs
        .into_iter()
        .map(|spec| {
            let needs = match spec.name.as_str() {
                ISLAND_OPEN | ISLAND_CLOSE | ISLAND_STATUS => island_needs,
                POPOVER_OPEN | POPOVER_CLOSE => Some(Capability::Tray),
                LAUNCHER_WINDOW_OPEN | LAUNCHER_WINDOW_CLOSE => {
                    crate::features::needs(toolcrab_launcher::ID)
                }
                _ => None,
            };
            spec.needs(needs)
        })
        .filter(|spec| spec.offered_on(capabilities))
        .collect()
}

/// Whether `name` is one of these commands, on this system or not.
pub fn handles(name: &str) -> bool {
    specs_on(&Capabilities::ALL)
        .iter()
        .any(|spec| spec.name == name)
}

/// Runs one of these commands ([`handles`] is true for its name).
pub fn run(command: Command, caller: Caller, cx: &mut App) -> Result<Value, CommandError> {
    let capabilities = toolcrab_platform::capabilities();
    checked(&command, crate::settings::get(cx), &capabilities)?;
    let text = |key: &str| command.args[key].as_str();
    match command.name.as_str() {
        ISLAND_OPEN => {
            let window = shown_island(cx)?;
            if let Some(section) = text("section") {
                let shown = island_sections(cx);
                if !shown.contains(&section) {
                    return Err(failed(not_in_island(section, &shown)));
                }
            }
            window.open_on(text("section"), cx);
            island_status(cx)
        }
        ISLAND_CLOSE => {
            shown_island(cx)?;
            island::collapse(cx);
            island_status(cx)
        }
        ISLAND_STATUS => island_status(cx),
        POPOVER_OPEN => {
            let wanted = match text("section") {
                Some(wanted) => Some(running_section(
                    wanted,
                    toolcrab_ui::i18n::english("the menu-bar panel", "the %{tray} panel"),
                    cx,
                )?),
                None => None,
            };
            let shown = popover::shown_section(cx);
            let open = popover::is_open(cx);
            if !open || wanted.is_some_and(|wanted| shown != Some(wanted)) {
                popover::toggle_app(crate::tray::tray_anchor(cx), wanted, cx);
            } else {
                popover::asked_again(cx);
            }
            Ok(json!({ "open": popover::is_open(cx), "section": popover::shown_section(cx) }))
        }
        POPOVER_CLOSE => {
            popover::close(cx);
            Ok(json!({ "open": popover::is_open(cx) }))
        }
        LAUNCHER_WINDOW_OPEN => {
            if !toolcrab_ui::host::is_running(cx, toolcrab_launcher::ID) {
                return Err(failed(
                    "the launcher is off. Turn it on with `settings.set features.launcher true`, \
                     or ask the user to turn it on in Settings → Modules."
                        .into(),
                ));
            }
            launcher_window::open(cx);
            Ok(json!({ "open": launcher_window::is_open(cx) }))
        }
        LAUNCHER_WINDOW_CLOSE => {
            launcher_window::close(cx);
            Ok(json!({ "open": launcher_window::is_open(cx) }))
        }
        WINDOW_OPEN => window_open(text("tool"), text("page"), cx),
        WINDOW_CLOSE => Ok(closed(
            text("window").unwrap_or(WINDOWS[0]),
            main_window::close(cx),
        )),
        ATTENTION_LIST => Ok(crate::attention::listing_for(
            &crate::attention::current(cx),
            caller,
        )),
        APP_QUIT => {
            crate::ipc::after_the_answer(cx, |cx| cx.quit());
            Ok(json!({ "quitting": true }))
        }
        _ => widget_command(&command, caller, cx),
    }
}

/// The island window, or why there is none.
fn shown_island(cx: &App) -> Result<toolcrab_island::ui::Island, CommandError> {
    if !cx
        .global::<crate::Features>()
        .0
        .is_running(toolcrab_island::ID)
    {
        return Err(failed(
            "the island is off. Turn it on with `settings.set features.island true`, or ask the \
             user to turn it on in Settings → Modules."
                .into(),
        ));
    }
    island::window(cx).ok_or_else(|| {
        failed(
            "the island is on but could not be shown on this screen (the app's log says why); \
             use `popover.open` instead."
                .into(),
        )
    })
}

/// The tabs the island has now: the running sections that `[island] sections` names.
fn island_sections(cx: &App) -> Vec<&'static str> {
    let running = popover::running_section_ids(cx);
    let configured = island::island_settings(cx).sections;
    toolcrab_island::shown_sections(configured.as_deref(), &running)
}

/// Why the island cannot show `section`, and how to add it.
fn not_in_island(section: &str, shown: &[&str]) -> String {
    let has = if shown.is_empty() {
        "it has no tabs".to_string()
    } else {
        format!("it has {}", shown.join(", "))
    };
    let mut wanted: Vec<&str> = shown.to_vec();
    wanted.push(section);
    format!(
        "the island has no `{section}` tab: {has}. Add it with `settings.set island.sections \
         {}` (its feature must run).",
        wanted.join(",")
    )
}

/// `island.status`.
fn island_status(cx: &App) -> Result<Value, CommandError> {
    let window = shown_island(cx)?;
    let (phase, section) = window
        .state(cx)
        .ok_or_else(|| failed("the island window is gone".into()))?;
    Ok(json!({
        "state": phase_word(phase),
        "section": section,
        "sections": island_sections(cx),
    }))
}

/// The word `island.status` gives a phase.
fn phase_word(phase: Phase) -> &'static str {
    match phase {
        Phase::Closed => "closed",
        Phase::Peek => "peek",
        Phase::Expanded { .. } => "open",
    }
}

/// `wanted` as one of the running sections, or why `place` has no such tab.
fn running_section(wanted: &str, place: &str, cx: &App) -> Result<&'static str, CommandError> {
    let running = popover::running_section_ids(cx);
    running
        .iter()
        .copied()
        .find(|id| *id == wanted)
        .ok_or_else(|| {
            failed(format!(
                "{place} has no `{wanted}` tab: its feature is off. Turn it on with \
                 `settings.set features.{wanted} true`, or ask the user to turn it on in \
                 Settings → Modules."
            ))
        })
}

/// The answer of `window.close` for `window`, which was open (`was_open`) or not.
fn closed(window: &str, was_open: bool) -> Value {
    json!({
        "window": window,
        "open": false,
        "result": if was_open { "closed" } else { "was not open" },
    })
}

/// `window.open`: a tool, a settings page, or the window as it was.
fn window_open(
    tool: Option<&str>,
    page: Option<&str>,
    cx: &mut App,
) -> Result<Value, CommandError> {
    match (tool, page) {
        (Some(_), Some(_)) => Err(invalid("give `tool` or `page`, not both".into())),
        (Some(crate::home::ID), None) => {
            main_window::show_tool(crate::home::ID, cx);
            Ok(json!({ "mode": "tools", "tool": crate::home::ID }))
        }
        (Some(tool), None) => {
            let tool = running_section(tool, "the main window", cx)?;
            main_window::show_tool(tool, cx);
            Ok(json!({ "mode": "tools", "tool": tool }))
        }
        (None, Some(page)) => {
            let capabilities = toolcrab_platform::capabilities();
            let page = listed_page(page, crate::settings::get(cx), &capabilities)?;
            main_window::show_settings(page, cx);
            Ok(json!({ "mode": "settings", "page": page.id() }))
        }
        (None, None) => {
            main_window::raise_or_open(cx);
            Ok(json!({ "open": true }))
        }
    }
}

/// What [`run`] checks of `command` before it acts, with `settings` where the session offers
/// `capabilities`: the command is offered, a named real settings page is listed (one this system
/// hides is `unsupported`, which the schema's enum of listed pages would call invalid) and the
/// arguments fit the schema (an id of no page gets the schema's list of pages).
fn checked(
    command: &Command,
    settings: &toolcrab_core::Settings,
    capabilities: &Capabilities,
) -> Result<(), CommandError> {
    let spec = offered_spec(&command.name, capabilities)?;
    if command.name == WINDOW_OPEN
        && let Some(page) = command.args["page"].as_str()
        && SettingsPage::all().iter().any(|known| known.id() == page)
    {
        listed_page(page, settings, capabilities)?;
    }
    validate_args(&spec, &command.args).map_err(invalid)
}

/// The spec of command `name` where the session offers `capabilities`; one it lacks what the
/// command needs is `unsupported`.
fn offered_spec(name: &str, capabilities: &Capabilities) -> Result<CommandSpec, CommandError> {
    if let Some(spec) = specs_on(capabilities)
        .into_iter()
        .find(|spec| spec.name == name)
    {
        return Ok(spec);
    }
    let needs = specs_on(&Capabilities::ALL)
        .into_iter()
        .find(|spec| spec.name == name)
        .and_then(|spec| spec.rules.needs);
    Err(match needs {
        Some(capability) => CommandError::unsupported(&format!("command `{name}`"), capability),
        None => CommandError::new(
            ErrorCode::UnknownCommand,
            format!("unknown command `{name}`"),
        ),
    })
}

/// The settings page `id` among those listed with `settings` and `capabilities`.
fn listed_page(
    id: &str,
    settings: &toolcrab_core::Settings,
    capabilities: &toolcrab_platform::Capabilities,
) -> Result<SettingsPage, CommandError> {
    page_among(
        id,
        &SettingsPage::listed(settings, capabilities),
        capabilities,
    )
}

/// The settings page `id` among the `listed` ones; a page this system hides is `unsupported`,
/// naming the capability it needs that `capabilities` lacks or, with none to name, saying it has
/// nothing to show here; an id of no page is `invalid_args`.
fn page_among(
    id: &str,
    listed: &[SettingsPage],
    capabilities: &toolcrab_platform::Capabilities,
) -> Result<SettingsPage, CommandError> {
    if let Some(page) = listed.iter().find(|page| page.id() == id) {
        return Ok(*page);
    }
    if !SettingsPage::all().iter().any(|page| page.id() == id) {
        return Err(invalid(format!("unknown settings page `{id}`")));
    }
    let what = format!("settings page `{id}`");
    Err(match crate::settings_window::section_needs(id) {
        Some(capability) if !capabilities.offers(Some(capability)) => {
            CommandError::unsupported(&what, capability)
        }
        _ => CommandError::new(
            ErrorCode::Unsupported,
            format!("{what} has nothing to show on this system"),
        ),
    })
}

/// The `widgets.*` commands.
fn widget_command(command: &Command, caller: Caller, cx: &mut App) -> Result<Value, CommandError> {
    let args = &command.args;
    let place = Place::from_name(args["place"].as_str().unwrap_or_default())
        .ok_or_else(|| invalid("unknown place".into()))?;
    let capabilities = toolcrab_platform::capabilities();
    let listing = |cx: &App| {
        widgets::listing(
            place,
            &offered_widgets(widgets::list_now(place, cx), &capabilities),
            &offered_widgets(widgets::wide_now(place, cx), &capabilities),
            &widgets::available(cx),
        )
    };
    if command.name == WIDGETS_LIST {
        return Ok(listing(cx));
    }
    let widget = Widget::from_name(args["widget"].as_str().unwrap_or_default())
        .ok_or_else(|| invalid("unknown widget".into()))?;
    let edit = match command.name.as_str() {
        WIDGETS_ADD => Edit::Add(widget),
        WIDGETS_REMOVE => Edit::Remove(widget),
        WIDGETS_MOVE => {
            let position = args["position"].as_i64().unwrap_or(1).max(1) - 1;
            Edit::Move(widget, usize::try_from(position).unwrap_or(usize::MAX))
        }
        _ => Edit::Wide(widget, args["on"].as_bool().unwrap_or(false)),
    };
    let (list, wide) = edited_keeping(
        place,
        &widgets::list_now(place, cx),
        &widgets::wide_now(place, cx),
        &widgets::available(cx),
        edit,
        &capabilities,
    )
    .map_err(failed)?;
    let specs = settings_commands::all_now(cx);
    for (key, value) in [(place.list_key(), &list), (place.wide_key(), &wide)] {
        let name = format!("{}.{key}", place.section());
        let spec = setting::find(&specs, &name).map_err(failed)?;
        settings_commands::change(spec, json!(widgets::names(value)), caller, cx)?;
    }
    Ok(listing(cx))
}

/// The widgets of `list` that `capabilities` offers; the `widgets.*` commands neither show nor
/// count the others.
fn offered_widgets(list: Vec<Widget>, capabilities: &Capabilities) -> Vec<Widget> {
    list.into_iter()
        .filter(|widget| widget.offered_on(capabilities))
        .collect()
}

/// [`widgets::edited`] of the offered widgets of the stored `list` and `wide`, with the widgets
/// `capabilities` lacks kept in their places ([`merge_shown`], the rule `settings.set` keeps).
pub(crate) fn edited_keeping(
    place: Place,
    list: &[Widget],
    wide: &[Widget],
    available: &[Widget],
    edit: Edit,
    capabilities: &Capabilities,
) -> Result<(Vec<Widget>, Vec<Widget>), String> {
    let (new_list, new_wide) = widgets::edited(
        place,
        &offered_widgets(list.to_vec(), capabilities),
        &offered_widgets(wide.to_vec(), capabilities),
        available,
        edit,
    )?;
    let hidden = |widget: &Widget| !widget.offered_on(capabilities);
    Ok((
        merge_shown(list, &new_list, hidden),
        merge_shown(wide, &new_wide, hidden),
    ))
}

fn invalid(message: String) -> CommandError {
    CommandError::new(ErrorCode::InvalidArgs, message)
}

fn failed(message: String) -> CommandError {
    CommandError::new(ErrorCode::Failed, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use toolcrab_platform::{Capabilities, Capability, Support};

    /// What `run` answers `window.open --page id` before it acts.
    fn open_page(id: &str, capabilities: &Capabilities) -> Result<(), CommandError> {
        let command = Command::new(WINDOW_OPEN, json!({ "page": id }));
        checked(&command, &toolcrab_core::Settings::default(), capabilities)
    }

    #[test]
    fn window_open_opens_a_listed_page_and_says_why_another_is_not() {
        let settings = toolcrab_core::Settings::default();
        let every = SettingsPage::all();
        for page in &every {
            assert_eq!(
                open_page(page.id(), &Capabilities::ALL),
                Ok(()),
                "{}",
                page.id()
            );
        }
        let mut sessions = vec![Capabilities::NONE];
        sessions.extend(
            Capability::ALL.map(|capability| Capabilities::ALL.with(capability, Support::Absent)),
        );
        let mut lacking = 0;
        for capabilities in sessions {
            let listed = SettingsPage::listed(&settings, &capabilities);
            for page in &every {
                let answer = open_page(page.id(), &capabilities);
                if listed.contains(page) {
                    assert_eq!(answer, Ok(()), "{}", page.id());
                    continue;
                }
                let error = answer.unwrap_err();
                assert_eq!(error.code, ErrorCode::Unsupported, "{}", page.id());
                let needs = crate::settings_window::section_needs(page.id())
                    .expect("only a gated page hides");
                if page.id() == toolcrab_launcher::ID && capabilities.offers(Some(needs)) {
                    assert!(!capabilities.offers(Some(Capability::GlobalHotkeys)));
                    assert!(
                        error.message.contains("has nothing to show"),
                        "its only row is a hotkey: {}",
                        error.message
                    );
                    continue;
                }
                assert!(!capabilities.offers(Some(needs)), "{}", page.id());
                assert!(
                    error
                        .message
                        .contains(&format!("`{}` capability", needs.name())),
                    "{}",
                    error.message
                );
                lacking += 1;
            }
        }
        assert!(lacking >= 2, "{lacking}");
        assert_eq!(
            open_page(SettingsPage::GENERAL.id(), &Capabilities::NONE),
            Ok(())
        );
        for id in ["nope", "", "General", "home"] {
            for capabilities in [Capabilities::ALL, Capabilities::NONE] {
                let error = open_page(id, &capabilities).unwrap_err();
                assert_eq!(error.code, ErrorCode::InvalidArgs, "{id:?}");
            }
        }
        let both = Command::new(WINDOW_OPEN, json!({ "page": "general", "x": 1 }));
        assert_eq!(
            checked(&both, &settings, &Capabilities::ALL)
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgs,
            "a listed page still goes through the schema"
        );
    }

    #[test]
    fn an_id_of_no_page_gets_the_schemas_list_of_pages() {
        let pages: Vec<&str> = SettingsPage::listed(&Default::default(), &Capabilities::ALL)
            .into_iter()
            .map(SettingsPage::id)
            .collect();
        for id in ["nope", "", "General", "home"] {
            let error = open_page(id, &Capabilities::ALL).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidArgs, "{id:?}");
            assert_eq!(
                error.message,
                format!("`page` must be one of: {}", pages.join(", ")),
                "{id:?}"
            );
        }
        assert_eq!(
            open_page("nope", &Capabilities::ALL).unwrap_err().message,
            "`page` must be one of: general, modules, agents, clipboard, selection, launcher, \
             audio, island, color, monitor, timer, dictation, read_aloud, text, processes, homebrew, about"
        );
    }

    #[test]
    fn a_page_hidden_with_nothing_to_show_says_so() {
        let general = SettingsPage::GENERAL;
        let timer = SettingsPage(toolcrab_timer::ID);
        let listed = [SettingsPage::MODULES];
        for (page, capabilities) in [
            (general, Capabilities::ALL),
            (general, Capabilities::NONE),
            (timer, Capabilities::NONE),
        ] {
            let error = page_among(page.id(), &listed, &capabilities).unwrap_err();
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.message,
                format!(
                    "settings page `{}` has nothing to show on this system",
                    page.id()
                )
            );
        }
        let audio = SettingsPage("audio");
        let without = Capabilities::ALL.with(Capability::PerAppVolume, Support::Absent);
        assert!(
            page_among(audio.id(), &listed, &without)
                .unwrap_err()
                .message
                .contains("`per_app_volume` capability"),
            "a capability to name wins over the empty page"
        );
        assert_eq!(
            page_among(audio.id(), &[audio], &without),
            Ok(audio),
            "listed is listed"
        );
        assert_eq!(
            page_among("nope", &listed, &Capabilities::ALL)
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgs
        );
    }

    #[test]
    fn the_widget_commands_keep_a_widget_of_an_absent_feature_in_its_place() {
        let named = |names: &[&str]| -> Vec<Widget> {
            names
                .iter()
                .map(|name| Widget::from_name(name).unwrap())
                .collect()
        };
        let list = named(&["timer", "gpu", "media", "cpu"]);
        assert_eq!(offered_widgets(list.clone(), &Capabilities::ALL), list);
        let no_sample = Capabilities::ALL.with(Capability::SystemSample, Support::Absent);
        assert_eq!(
            offered_widgets(list.clone(), &no_sample),
            named(&["timer", "media"])
        );
        assert_eq!(
            offered_widgets(list.clone(), &Capabilities::NONE),
            named(&["timer"])
        );
        let available = offered_widgets(Widget::all(), &no_sample);
        let edit = |edit: Edit, capabilities: &Capabilities| {
            edited_keeping(Place::Home, &list, &[], &available, edit, capabilities)
        };
        let [timer, media] = [named(&["timer"])[0], named(&["media"])[0]];
        assert_eq!(
            edit(Edit::Move(timer, 0), &no_sample),
            Ok((list.clone(), Vec::new())),
            "a move to where it is rewrites nothing"
        );
        assert_eq!(
            edit(Edit::Move(media, 0), &no_sample),
            Ok((named(&["media", "gpu", "timer", "cpu"]), Vec::new())),
            "the hidden ones keep their places"
        );
        assert_eq!(
            edit(Edit::Remove(timer), &no_sample),
            Ok((named(&["gpu", "media", "cpu"]), Vec::new()))
        );
        assert_eq!(
            edit(Edit::Wide(media, true), &no_sample),
            Ok((list.clone(), named(&["media"])))
        );
        assert!(
            edit(Edit::Move(timer, 2), &no_sample).is_err(),
            "positions count only the offered widgets"
        );
        assert_eq!(
            edit(Edit::Move(timer, 2), &Capabilities::ALL),
            Ok((named(&["gpu", "media", "timer", "cpu"]), Vec::new())),
            "with every capability as `widgets::edited`"
        );
    }

    fn spec(name: &str) -> CommandSpec {
        specs_on(&Capabilities::ALL)
            .into_iter()
            .find(|spec| spec.name == name)
            .unwrap()
    }

    #[test]
    fn every_command_is_handled_and_named_after_a_place_of_the_app() {
        for spec in specs_on(&Capabilities::ALL) {
            assert!(handles(&spec.name), "{}", spec.name);
            let prefix = spec.name.split('.').next().unwrap();
            assert!(
                [
                    "island",
                    "popover",
                    "launcher_window",
                    "window",
                    "widgets",
                    "attention",
                    "app"
                ]
                .contains(&prefix),
                "{}",
                spec.name
            );
        }
        assert!(
            !handles("island.notice"),
            "the debug notice is the island feature's"
        );
        assert!(!handles("island.nope"));
        assert!(!handles("settings.set"));
    }

    #[gpui::test]
    fn only_the_user_quits_the_app(cx: &mut gpui::TestAppContext) {
        assert!(spec(APP_QUIT).rules.user_only);
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::settings::store_for_test(cx, Default::default());
            let call = |args| Command::new(APP_QUIT, args);
            for agent in [None, Some("codex")] {
                let error = settings_commands::dispatch_agent(
                    call(json!({})),
                    crate::agents::once::Call {
                        key: agent.unwrap_or("unnamed"),
                        reads: None,
                    },
                    cx,
                )
                .unwrap_err();
                assert!(
                    error.message.contains("only the user runs `app.quit`"),
                    "{}",
                    error.message
                );
            }
            let refused = settings_commands::dispatch(call(json!({})), Caller::Mcp, cx);
            assert!(refused.unwrap_err().message.starts_with("Refused:"));
            let user = settings_commands::dispatch(call(json!({})), Caller::Cli, cx);
            assert_eq!(user.unwrap(), json!({ "quitting": true }));
            let extra = settings_commands::dispatch(call(json!({ "now": 1 })), Caller::Cli, cx);
            assert_eq!(extra.unwrap_err().code, ErrorCode::InvalidArgs);
        });
    }

    #[test]
    fn the_arguments_are_checked_by_the_schema() {
        let check = |name: &str, args: Value| validate_args(&spec(name), &args);
        assert_eq!(check(ISLAND_OPEN, json!({})), Ok(()));
        assert_eq!(check(ISLAND_OPEN, json!({ "section": "audio" })), Ok(()));
        assert!(check(ISLAND_OPEN, json!({ "section": "nope" })).is_err());
        assert!(check(ISLAND_OPEN, json!({ "section": "home" })).is_err());
        assert!(check(ISLAND_CLOSE, json!({ "x": 1 })).is_err());
        assert_eq!(check(POPOVER_OPEN, json!({ "section": "timer" })), Ok(()));
        assert!(check(POPOVER_OPEN, json!({ "section": "Timer" })).is_err());
        for name in [LAUNCHER_WINDOW_OPEN, LAUNCHER_WINDOW_CLOSE] {
            assert_eq!(check(name, json!({})), Ok(()));
            assert!(check(name, json!({ "query": "zed" })).is_err(), "{name}");
            assert_eq!(spec(name).effect, spec(POPOVER_OPEN).effect);
        }
        assert_eq!(check(WINDOW_OPEN, json!({})), Ok(()));
        assert_eq!(check(WINDOW_OPEN, json!({ "tool": "home" })), Ok(()));
        assert_eq!(check(WINDOW_OPEN, json!({ "page": "modules" })), Ok(()));
        assert_eq!(check(WINDOW_OPEN, json!({ "page": "agents" })), Ok(()));
        assert!(check(WINDOW_OPEN, json!({ "page": "Agents" })).is_err());
        assert!(check(WINDOW_OPEN, json!({ "tool": "settings" })).is_err());
        assert!(
            check(WIDGETS_LIST, json!({})).is_err(),
            "the place is required"
        );
        assert!(check(WIDGETS_LIST, json!({ "place": "popover" })).is_err());
        assert_eq!(
            check(WIDGETS_ADD, json!({ "place": "home", "widget": "gpu" })),
            Ok(())
        );
        assert!(check(WIDGETS_ADD, json!({ "place": "home", "widget": "mixer" })).is_err());
        for position in [0, -1] {
            assert!(
                check(
                    WIDGETS_MOVE,
                    json!({ "place": "home", "widget": "gpu", "position": position })
                )
                .is_err(),
                "{position}"
            );
        }
        assert_eq!(
            check(
                WIDGETS_MOVE,
                json!({ "place": "home", "widget": "gpu", "position": 1 })
            ),
            Ok(())
        );
        assert!(check(WIDGETS_WIDE, json!({ "place": "home", "widget": "gpu" })).is_err());
        assert_eq!(
            spec(WIDGETS_MOVE).positional(),
            ["place", "widget", "position"]
        );
        assert_eq!(spec(WIDGETS_WIDE).positional(), ["place", "widget", "on"]);
        assert_eq!(
            check(WINDOW_CLOSE, json!({})),
            Ok(()),
            "the main window by default"
        );
        assert_eq!(check(WINDOW_CLOSE, json!({ "window": "main" })), Ok(()));
        for unknown in ["settings", "popover", "Main", ""] {
            let error = check(WINDOW_CLOSE, json!({ "window": unknown })).unwrap_err();
            assert!(
                error.contains("must be one of: main"),
                "{unknown:?}: {error}"
            );
        }
        assert!(spec(WINDOW_CLOSE).description.contains("popover.close"));
        assert!(spec(WINDOW_CLOSE).description.contains("keeps running"));
        assert_eq!(spec(WINDOW_CLOSE).positional(), ["window"]);
        assert_eq!(spec(WINDOW_CLOSE).effect, Effect::Idempotent);
        assert_eq!(spec(ATTENTION_LIST).effect, Effect::ReadOnly);
        assert!(check(ATTENTION_LIST, json!({ "x": 1 })).is_err());
        assert_eq!(spec(ISLAND_STATUS).effect, Effect::ReadOnly);
        assert_eq!(spec(WIDGETS_LIST).effect, Effect::ReadOnly);
    }

    #[test]
    fn closing_says_whether_the_window_was_open() {
        assert_eq!(
            closed("main", true),
            json!({ "window": "main", "open": false, "result": "closed" })
        );
        assert_eq!(
            closed("main", false),
            json!({ "window": "main", "open": false, "result": "was not open" })
        );
    }

    #[test]
    fn every_island_phase_has_its_word() {
        assert_eq!(phase_word(Phase::Closed), "closed");
        assert_eq!(phase_word(Phase::Peek), "peek");
        for by_hover in [false, true] {
            assert_eq!(phase_word(Phase::Expanded { by_hover }), "open");
        }
    }

    #[test]
    fn a_missing_island_tab_says_how_to_add_it() {
        assert_eq!(
            not_in_island("timer", &["clipboard", "audio"]),
            "the island has no `timer` tab: it has clipboard, audio. Add it with \
             `settings.set island.sections clipboard,audio,timer` (its feature must run)."
        );
        assert!(not_in_island("audio", &[]).contains("it has no tabs"));
        assert!(not_in_island("audio", &[]).contains("island.sections audio`"));
    }
}
