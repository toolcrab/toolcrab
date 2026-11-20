//! Commands for what the user does with the app's own windows: open and close the island and
//! the menu-bar popover, show a tool or a settings page in the main window or close it, edit
//! the widget panels by name and position, and list what the attention indicator shows. Each reuses the action the UI runs (the island
//! hotkey, the tray click, the window's `show_*`, the panel's buttons); a widget change is
//! stored through `settings_commands::change`, so it is checked and applied like
//! `settings.set` of the same key.

use gpui::App;
use serde_json::{Value, json};
use toolcrab_core::setting;
use toolcrab_core::{
    Caller, Command, CommandError, CommandSpec, Effect, ErrorCode, LogArgs, validate_args,
};
use toolcrab_island::service::machine::Phase;
use toolcrab_platform::{Capabilities, Capability};

use crate::settings_window::SettingsPage;
use crate::widgets::{self, Edit, Place, Widget};
use crate::{island, main_window, popover, settings_commands};

pub const ISLAND_OPEN: &str = "island.open";
pub const ISLAND_CLOSE: &str = "island.close";
pub const ISLAND_STATUS: &str = "island.status";
pub const POPOVER_OPEN: &str = "popover.open";
pub const POPOVER_CLOSE: &str = "popover.close";
pub const WINDOW_OPEN: &str = "window.open";
pub const WINDOW_CLOSE: &str = "window.close";
pub const ATTENTION_LIST: &str = "attention.list";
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
        "enum": Widget::all()
            .into_iter()
            .filter(|widget| capabilities.offers(crate::features::needs(widget.feature())))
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
            description: "Open the island as its hotkey does, on one of its tabs if named. Fails \
                          while the island is off or cannot be shown."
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
            "Whether the island is closed, peeking or open, the tab it shows while open, and \
             the tabs it has.",
            Effect::ReadOnly,
        ),
        CommandSpec {
            name: POPOVER_OPEN.into(),
            description: "Open the menu-bar panel under the tray icon, like a click on it, on \
                          one of its tabs if named (else the tab shown last)."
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
            "Close the menu-bar panel.",
            Effect::Idempotent,
        )
        .logs(LogArgs::All),
        CommandSpec {
            name: WINDOW_OPEN.into(),
            description: "Bring the main window to the front, on a tool (Home or a running \
                          feature's tool) or a settings page; with neither, as it was."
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
            description: "Close the main window, like its close button; Toolcrab keeps running in \
                          the menu bar. Settings are part of the main window. Use popover.close \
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
            "What the attention indicator shows now (Homebrew updates or a failed check, copies \
             that look like passwords, a missing permission): each item with a stable id, its \
             source, severity, count and English text. An empty list when nothing needs \
             attention.",
            Effect::ReadOnly,
        ),
        CommandSpec {
            name: WIDGETS_LIST.into(),
            description: "The widgets of a panel in order: position (1 = first), full width or \
                          not, whether each shows and why not, and what can be added."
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
    ];
    specs
        .into_iter()
        .map(|spec| {
            let needs = match spec.name.as_str() {
                ISLAND_OPEN | ISLAND_CLOSE | ISLAND_STATUS => island_needs,
                POPOVER_OPEN | POPOVER_CLOSE => Some(Capability::Tray),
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

/// Runs one of these commands (`handles` is true for its name).
pub fn run(command: Command, caller: Caller, cx: &mut App) -> Result<Value, CommandError> {
    let spec = offered_spec(&command.name, &toolcrab_platform::capabilities())?;
    validate_args(&spec, &command.args).map_err(invalid)?;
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
                Some(wanted) => Some(running_section(wanted, "the menu-bar panel", cx)?),
                None => None,
            };
            let shown = popover::shown_section(cx);
            let open = popover::is_open(cx);
            // The tray click toggles: it only runs when it opens or switches the tab.
            if !open || wanted.is_some_and(|wanted| shown != Some(wanted)) {
                popover::toggle_app(crate::tray::tray_anchor(cx), wanted, cx);
            }
            Ok(json!({ "open": popover::is_open(cx), "section": popover::shown_section(cx) }))
        }
        POPOVER_CLOSE => {
            popover::close(cx);
            Ok(json!({ "open": popover::is_open(cx) }))
        }
        WINDOW_OPEN => window_open(text("tool"), text("page"), cx),
        WINDOW_CLOSE => Ok(closed(
            text("window").unwrap_or(WINDOWS[0]),
            main_window::close(cx),
        )),
        ATTENTION_LIST => Ok(crate::attention::listing(&crate::attention::current(cx))),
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

/// The settings page `id` among those listed with `settings` and `capabilities`; a page this
/// system cannot show is `unsupported`, naming the capability it needs.
fn listed_page(
    id: &str,
    settings: &toolcrab_core::Settings,
    capabilities: &toolcrab_platform::Capabilities,
) -> Result<SettingsPage, CommandError> {
    if let Some(page) = SettingsPage::listed(settings, capabilities)
        .into_iter()
        .find(|page| page.id() == id)
    {
        return Ok(page);
    }
    let known = SettingsPage::all().into_iter().find(|page| page.id() == id);
    match known.and_then(|page| crate::features::needs(page.id())) {
        Some(capability) if !capabilities.offers(Some(capability)) => Err(
            CommandError::unsupported(&format!("settings page `{id}`"), capability),
        ),
        _ => Err(invalid(format!("unknown settings page `{id}`"))),
    }
}

/// The `widgets.*` commands.
fn widget_command(command: &Command, caller: Caller, cx: &mut App) -> Result<Value, CommandError> {
    let args = &command.args;
    let place = Place::from_name(args["place"].as_str().unwrap_or_default())
        .ok_or_else(|| invalid("unknown place".into()))?;
    let listing = |cx: &App| {
        widgets::listing(
            place,
            &widgets::list_now(place, cx),
            &widgets::wide_now(place, cx),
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
    let (list, wide) = widgets::edited(
        place,
        &widgets::list_now(place, cx),
        &widgets::wide_now(place, cx),
        &widgets::available(cx),
        edit,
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

    #[test]
    fn window_open_finds_only_the_pages_listed_on_this_system() {
        let settings = toolcrab_core::Settings::default();
        let every = SettingsPage::all();
        for page in &every {
            assert_eq!(
                listed_page(page.id(), &settings, &Capabilities::ALL),
                Ok(*page),
                "with every capability every page opens"
            );
        }
        let gated: Vec<(SettingsPage, Capability)> = every
            .iter()
            .filter_map(|page| Some((*page, crate::features::needs(page.id())?)))
            .collect();
        assert!(gated.len() >= 2, "{gated:?}");
        for capability in Capability::ALL {
            let without = Capabilities::ALL.with(capability, Support::Absent);
            for page in &every {
                let answer = listed_page(page.id(), &settings, &without);
                match gated.iter().find(|(gated, _)| gated == page) {
                    Some((_, needs)) if *needs == capability => {
                        let error = answer.unwrap_err();
                        assert_eq!(error.code, ErrorCode::Unsupported, "{}", page.id());
                        assert!(
                            error.message.contains(&format!("`{}`", capability.name())),
                            "{}",
                            error.message
                        );
                    }
                    _ => assert_eq!(answer, Ok(*page), "{} without {capability:?}", page.id()),
                }
            }
        }
        assert_eq!(
            listed_page(SettingsPage::GENERAL.id(), &settings, &Capabilities::NONE),
            Ok(SettingsPage::GENERAL)
        );
        for id in ["nope", "", "General"] {
            for capabilities in [Capabilities::ALL, Capabilities::NONE] {
                let error = listed_page(id, &settings, &capabilities).unwrap_err();
                assert_eq!(error.code, ErrorCode::InvalidArgs, "{id:?}");
            }
        }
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
                ["island", "popover", "window", "widgets", "attention"].contains(&prefix),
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
