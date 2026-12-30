//! The island: a black shape on the notch (a thin strip at the top edge on screens without one,
//! over a desktop panel or a Mac's menu bar) that opens like the iPhone's Dynamic Island and shows
//! the sections of the running features. [`service`] is the pure part (state machine, spring,
//! geometry); [`ui`] is the window. It knows nothing about other features: the app hands it their
//! sections, and features post closed-island notices and activities through
//! [`toolcrab_core::notice`].

pub mod service;
pub mod ui;

use anyhow::Result;
use serde_json::{Value, json};
use toolcrab_core::notice::{Notice, Notifier};
use toolcrab_core::setting::{Kind, SettingSpec};
use toolcrab_core::{Command, CommandSpec, Feature};
use toolcrab_platform::ModifierKey;

pub const ID: &str = "island";

/// The `[island]` section of the config.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct IslandSettings {
    /// Hovering the island opens it (it always opens on a click).
    pub open_on_hover: bool,
    /// Milliseconds of hovering before it opens; kept between 100 and 3000 (see
    /// [`IslandSettings::open_delay`]).
    pub open_delay_ms: i64,
    /// A key that must be held for hover to peek and open: a value of [`HOVER_MODIFIER_CHOICES`];
    /// `"none"` (or anything unknown) for no key.
    pub hover_modifier: String,
    /// System-wide hotkey that opens the island, e.g. `"ctrl+opt+cmd+i"`; empty for none.
    pub hotkey: String,
    /// Close the open island when the pointer stays away from it for `close_delay_ms`.
    pub close_on_leave: bool,
    /// Milliseconds; kept between 200 and 5000 (see [`IslandSettings::close_delay`]).
    pub close_delay_ms: i64,
    /// The section ids the island shows, in its tab order; `None` (key absent) =
    /// [`default_sections`].
    pub sections: Option<Vec<String>>,
    /// The closed island shows "Copied" when another app copies something.
    pub notify_copy: bool,
    /// The closed island shows the system output volume when it or the mute changes.
    pub notify_volume: bool,
    /// The closed island shows compact activities (keep awake).
    pub show_activities: bool,
    /// Where the activities show: one of [`ACTIVITIES_IN_CHOICES`]; `"tray"` (or anything unknown)
    /// for the tray icon, `"island"` for the closed island's ears.
    pub activities_in: String,
    /// The tray icon shows a sign for the highest tone of the attention items.
    pub tray_attention: bool,
    /// A mark on the closed island that asks for attention breathes; off: it only takes its
    /// colour, with a steady glow while it would breathe.
    pub pulse_for_attention: bool,
    /// Points; the closed strip's thickness where the closed island is a strip; kept between 2 and
    /// 5 (see [`IslandSettings::strip_thickness()`]).
    pub strip_thickness: i64,
}

impl Default for IslandSettings {
    fn default() -> Self {
        Self {
            open_on_hover: true,
            open_delay_ms: service::tuning::DEFAULT_OPEN_DELAY.as_millis() as i64,
            hover_modifier: "none".into(),
            hotkey: String::new(),
            close_on_leave: true,
            close_delay_ms: 1000,
            sections: None,
            notify_copy: true,
            notify_volume: true,
            show_activities: true,
            activities_in: "tray".into(),
            tray_attention: false,
            pulse_for_attention: true,
            strip_thickness: service::tuning::DEFAULT_STRIP_THICKNESS,
        }
    }
}

impl IslandSettings {
    /// The open delay, clamped to the allowed range.
    pub fn open_delay(&self) -> std::time::Duration {
        service::tuning::clamp_open_delay(self.open_delay_ms)
    }

    /// Whether the open island closes when the pointer stays away: as set, and always where the
    /// system reports no pointer outside the island (no
    /// [`toolcrab_platform::Capability::GlobalPointer`]), since no click outside could close it
    /// there.
    pub fn closes_on_leave(&self, capabilities: &toolcrab_platform::Capabilities) -> bool {
        self.close_on_leave || !capabilities.global_pointer.usable()
    }

    /// The key hover needs in this session: none where held keys cannot be read system-wide (no
    /// [`toolcrab_platform::Capability::GlobalPointer`]) or this key cannot be
    /// ([`toolcrab_platform::modifier_readable`]).
    pub fn hover_key(&self, capabilities: &toolcrab_platform::Capabilities) -> Option<ModifierKey> {
        self.hover_modifier().filter(|key| {
            capabilities.global_pointer.usable() && toolcrab_platform::modifier_readable(*key)
        })
    }

    /// The key hover needs; `None` for none (also for an unknown value).
    pub fn hover_modifier(&self) -> Option<ModifierKey> {
        modifier_of(&self.hover_modifier)
    }

    /// Whether the activities show in the island's ears (else in the tray icon).
    pub fn activities_in_island(&self) -> bool {
        self.activities_in == "island"
    }

    /// The close delay, clamped to the allowed range.
    pub fn close_delay(&self) -> std::time::Duration {
        service::tuning::clamp_close_delay(self.close_delay_ms)
    }

    /// The strip's thickness in points, clamped to the allowed range.
    pub fn strip_thickness(&self) -> f32 {
        service::tuning::clamp_strip_thickness(self.strip_thickness)
    }

    /// Whether `notice` shows: its [`Notice::island_switch()`] is on, or it names none. A switch
    /// that is no notice switch here is a mistake of its feature; the notice shows, with a message.
    pub fn allows(&self, notice: &Notice) -> bool {
        let Some(key) = notice.island_switch else {
            return true;
        };
        self.notice_switch(key).unwrap_or_else(|| {
            log::warn!("notice {}: no [island] switch {key:?}", notice.kind);
            true
        })
    }

    /// The value of the notice switch `key`; `None` for a key that is no notice switch.
    fn notice_switch(&self, key: &str) -> Option<bool> {
        match key {
            "notify_copy" => Some(self.notify_copy),
            "notify_volume" => Some(self.notify_volume),
            _ => None,
        }
    }
}

/// The `[island]` keys a notice may name as its [`Notice::island_switch()`].
pub const NOTICE_SWITCHES: [&str; 2] = ["notify_copy", "notify_volume"];

/// The `[island]` settings of this crate for the settings registry; the app adds the island's
/// quick strip and widget panel. `section_ids` are the sections the app can show.
pub fn settings(section_ids: &[&'static str]) -> Vec<SettingSpec> {
    use service::tuning::*;
    let defaults = IslandSettings::default();
    let spec = |key, label, kind, default, description| {
        SettingSpec::new(ID, key, label, kind, default, description).page("Island")
    };
    vec![
        spec(
            "open_on_hover",
            "Open on hover",
            Kind::Bool,
            json!(defaults.open_on_hover),
            "Hovering the island opens it; off: only a click or the hotkey opens it.",
        ),
        spec(
            "open_delay_ms",
            "Open delay",
            Kind::Integer {
                min: MIN_OPEN_DELAY_MS,
                max: MAX_OPEN_DELAY_MS,
            },
            json!(defaults.open_delay_ms),
            "Milliseconds the pointer rests on the island before it opens.",
        ),
        spec(
            "hover_modifier",
            "Hover needs key",
            Kind::Enum(HOVER_MODIFIER_CHOICES.map(|(word, _)| word).to_vec()),
            json!(defaults.hover_modifier),
            "A key that must be held for hover to open the island; none for no key. Fn cannot be read on Windows and acts as none there.",
        ),
        toolcrab_ui::hotkeys::when_applied(spec(
            "hotkey",
            "Hotkey",
            Kind::Text {
                check: Some(|text| toolcrab_platform::Hotkey::parse(text).map(|_| ())),
            },
            json!(defaults.hotkey),
            toolcrab_ui::hotkey_setting_description!(
                "Opens the island from any app, such as \"ctrl+opt+cmd+i\"; empty for none."
            ),
        )),
        spec(
            "close_on_leave",
            "Close when the pointer leaves the island",
            Kind::Bool,
            json!(defaults.close_on_leave),
            "The open island closes when the pointer stays away from it.",
        ),
        spec(
            "close_delay_ms",
            "After",
            Kind::Integer {
                min: MIN_CLOSE_DELAY_MS,
                max: MAX_CLOSE_DELAY_MS,
            },
            json!(defaults.close_delay_ms),
            "Milliseconds the pointer may be away before the open island closes.",
        ),
        spec(
            "sections",
            "Show in the island",
            Kind::List {
                members: Some(section_ids.to_vec()),
            },
            json!(DEFAULT_SECTIONS),
            "The sections the island shows as tabs, in this order.",
        ),
        spec(
            "notify_copy",
            "Copied",
            Kind::Bool,
            json!(defaults.notify_copy),
            "The closed island shows \"Copied\" and the kind when another app copies.",
        ),
        spec(
            "notify_volume",
            "Volume",
            Kind::Bool,
            json!(defaults.notify_volume),
            "The closed island shows the system volume when it or the mute changes.",
        ),
        spec(
            "show_activities",
            "Activities",
            Kind::Bool,
            json!(defaults.show_activities),
            "The closed island shows small icons while something runs, like keep awake.",
        ),
        spec(
            "activities_in",
            "Show running activities in",
            Kind::Enum(ACTIVITIES_IN_CHOICES.to_vec()),
            json!(defaults.activities_in),
            "Where a running timer and keep awake show: \"tray\" (the tray icon) or \"island\" (beside the notch, where they can cover menus). Short notices always show in the island.",
        ),
        spec(
            "tray_attention",
            toolcrab_ui::i18n::english(
                "Show an attention sign beside the menu bar icon",
                "Show an attention sign beside the %{tray} icon",
            ),
            Kind::Bool,
            json!(defaults.tray_attention),
            "The tray icon shows an info, warning or error sign while something needs attention.",
        ),
        spec(
            "pulse_for_attention",
            "Pulse for attention",
            Kind::Bool,
            json!(defaults.pulse_for_attention),
            "A mark on the closed island that needs the user (a paused dictation that hears speech, a failure) breathes in its colour; off: the colour and a steady glow, no motion.",
        ),
        spec(
            "strip_thickness",
            "Strip thickness",
            Kind::Integer {
                min: MIN_STRIP_THICKNESS,
                max: MAX_STRIP_THICKNESS,
            },
            json!(defaults.strip_thickness),
            "Points; how thick the closed island's thin strip is on a screen where it is a strip.",
        ),
    ]
}

/// The `[island] activities_in` values.
pub const ACTIVITIES_IN_CHOICES: [&str; 2] = ["tray", "island"];

/// The `[island] hover_modifier` values with their labels.
pub const HOVER_MODIFIER_CHOICES: [(&str, &str); 6] = [
    ("none", "None"),
    ("option", "Option ⌥"),
    ("control", "Control ⌃"),
    ("command", "Command ⌘"),
    ("shift", "Shift ⇧"),
    ("fn", "Fn"),
];

/// The key a `hover_modifier` word names; `None` for "none" and unknown words.
fn modifier_of(word: &str) -> Option<ModifierKey> {
    match word {
        "option" => Some(ModifierKey::Option),
        "control" => Some(ModifierKey::Control),
        "command" => Some(ModifierKey::Command),
        "shift" => Some(ModifierKey::Shift),
        "fn" => Some(ModifierKey::Fn),
        _ => None,
    }
}

/// The [`HOVER_MODIFIER_CHOICES`] this system can read ([`toolcrab_platform::modifier_readable`]).
pub fn readable_hover_modifier_choices() -> Vec<(&'static str, &'static str)> {
    HOVER_MODIFIER_CHOICES
        .into_iter()
        .filter(|(word, _)| modifier_of(word).is_none_or(toolcrab_platform::modifier_readable))
        .collect()
}

/// The `[island] sections` default of the settings spec, on every OS.
pub const DEFAULT_SECTIONS: &[&str] = &["dictation", "agent_hub", "clipboard", "audio"];

/// The sections the island shows when `[island] sections` is absent: the [`DEFAULT_SECTIONS`] of
/// `available` (the running sections) in that list's order, else the first of `available`.
pub fn default_sections<'a>(available: &[&'a str]) -> Vec<&'a str> {
    let chosen: Vec<&str> = DEFAULT_SECTIONS
        .iter()
        .filter_map(|id| available.iter().find(|running| *running == id).copied())
        .collect();
    if chosen.is_empty() {
        return available.first().copied().into_iter().collect();
    }
    chosen
}

/// The sections the island shows: those of `available` (the running sections) that
/// `[island] sections` names, in the order of that list (or [`default_sections`] when the key is
/// absent). Unknown ids and stopped features are skipped here and stay in the config.
pub fn shown_sections<'a>(configured: Option<&[String]>, available: &[&'a str]) -> Vec<&'a str> {
    let Some(chosen) = configured else {
        return default_sections(available);
    };
    let mut shown: Vec<&str> = Vec::new();
    for id in chosen {
        if let Some(running) = available.iter().find(|running| **running == id.as_str())
            && !shown.contains(running)
        {
            shown.push(running);
        }
    }
    shown
}

/// The configured list after turning section `id` on (appended at the end) or off (removed).
/// Starts, when the key is absent, from [`DEFAULT_SECTIONS`] and what [`default_sections`] shows,
/// so the defaults stay first; other ids, also unknown ones, stay.
pub fn toggle_section(
    configured: Option<&[String]>,
    available: &[&str],
    id: &str,
    on: bool,
) -> Vec<String> {
    let mut list = saved_or_default(configured, available);
    list.retain(|existing| existing != id);
    if on {
        list.push(id.to_string());
    }
    list
}

/// The configured list after the island's shown tabs were dragged into `shown`: they take the
/// places they held in it, other ids stay where they were; `None` when nothing changed.
pub fn reordered_sections(
    configured: Option<&[String]>,
    available: &[&str],
    shown: &[&str],
) -> Option<Vec<String>> {
    let mut current: Vec<String> = Vec::new();
    for id in saved_or_default(configured, available) {
        if !current.contains(&id) {
            current.push(id);
        }
    }
    let shown: Vec<String> = shown.iter().map(|id| id.to_string()).collect();
    let next = toolcrab_ui::sortable::merge_subset(&current, &shown);
    (configured != Some(next.as_slice())).then_some(next)
}

/// `configured`, or for an absent key [`DEFAULT_SECTIONS`] followed by what [`default_sections`]
/// shows besides them.
fn saved_or_default(configured: Option<&[String]>, available: &[&str]) -> Vec<String> {
    if let Some(list) = configured {
        return list.to_vec();
    }
    let mut list: Vec<String> = DEFAULT_SECTIONS.iter().map(|id| id.to_string()).collect();
    for shown in default_sections(available) {
        if !list.iter().any(|kept| kept == shown) {
            list.push(shown.to_string());
        }
    }
    list
}

/// Whether the closed island is a thin strip on `top`: no notch, over other programs' content.
pub fn closed_shape_is_strip(top: &toolcrab_platform::TopOfScreen) -> bool {
    service::geometry::is_strip(top.notch.is_some(), top.over_foreign_content)
}

/// The island feature. It has no background work: running means the app shows the window.
#[derive(Default)]
pub struct IslandFeature {
    /// Where the debug command posts its notice.
    #[cfg_attr(
        not(debug_assertions),
        allow(
            dead_code,
            reason = "only the debug command reads it, and release builds have no such command"
        )
    )]
    notifier: Notifier,
}

impl IslandFeature {
    /// `notifier` is the one the app connects to the island window.
    pub fn new(notifier: Notifier) -> Self {
        Self { notifier }
    }
}

/// Debug builds only: `island.notice {text, detail?, percent?}` shows a notice without a real
/// event, when the app runs with `TOOLCRAB_DEBUG_ISLAND=1`.
#[cfg(debug_assertions)]
pub const DEBUG_NOTICE: &str = "island.notice";

#[cfg(debug_assertions)]
fn debug_commands(enabled: bool) -> Vec<CommandSpec> {
    if !enabled {
        return Vec::new();
    }
    vec![CommandSpec {
        name: DEBUG_NOTICE.into(),
        description: "Debug build only: show a notice on the closed island.".into(),
        params: serde_json::json!({
            "type": "object",
            "properties": {
                "text": { "type": "string", "description": "Text left of the notch." },
                "detail": { "type": "string", "description": "Text right of the notch." },
                "percent": { "type": "integer", "description": "A meter right of the notch, 0 to 100." },
            },
            "required": ["text"],
            "x-positional": ["text"],
        }),
        effect: toolcrab_core::Effect::Changes,
        rules: Default::default(),
    }]
}

#[cfg(debug_assertions)]
fn debug_notice(args: &Value) -> toolcrab_core::notice::Notice {
    use toolcrab_core::notice::{Glyph, Notice};
    let text = args["text"].as_str().unwrap_or_default();
    let notice = Notice::new("debug.notice", Glyph::Clipboard, text);
    match (args["percent"].as_i64(), args["detail"].as_str()) {
        (Some(percent), _) => Notice {
            glyph: Glyph::Speaker,
            ..notice.meter(percent as f32 / 100.0)
        },
        (None, Some(detail)) => notice.detail(detail),
        (None, None) => notice,
    }
}

#[cfg(debug_assertions)]
fn debug_env() -> bool {
    std::env::var_os("TOOLCRAB_DEBUG_ISLAND").is_some_and(|value| value == "1")
}

impl Feature for IslandFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn needs(&self) -> Option<toolcrab_platform::Capability> {
        Some(toolcrab_platform::Capability::OverlayWindows)
    }

    /// Its own tests run it on any OS, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || toolcrab_platform::capabilities().offers(self.needs())
    }

    fn name(&self) -> &'static str {
        "Island"
    }

    fn description(&self) -> &'static str {
        toolcrab_ui::i18n::english(
            "Opens the clipboard and the mixer from the notch (or a thin strip at the top edge).",
            "Opens the clipboard and the mixer from the top of the screen (or a capsule in the \
             %{tray}).",
        )
    }

    /// The island shows the user what agents do, so an agent must not hide it.
    fn private_switch(&self) -> bool {
        true
    }

    fn start(&mut self) -> Result<()> {
        Ok(())
    }

    fn stop(&mut self) {}

    fn commands(&self) -> Vec<CommandSpec> {
        #[cfg(debug_assertions)]
        return debug_commands(debug_env());
        #[cfg(not(debug_assertions))]
        Vec::new()
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        #[cfg(debug_assertions)]
        if command.name == DEBUG_NOTICE {
            self.notifier.notice(debug_notice(&command.args));
            return Ok(serde_json::json!({ "posted": true }));
        }
        anyhow::bail!("unknown command `{}`", command.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_closed_shape_is_a_strip_only_without_a_notch_over_foreign_content() {
        use toolcrab_platform::{NotchSize, ScreenRect, TopOfScreen};
        let top = |notch: bool, over_foreign_content| TopOfScreen {
            screen: ScreenRect {
                x: 0.0,
                y: 0.0,
                width: 1512.0,
                height: 982.0,
            },
            menu_bar_height: 37.0,
            notch: notch.then_some(NotchSize {
                width: 185.0,
                height: 32.0,
            }),
            centre_x: None,
            over_foreign_content,
        };
        let strip = |notch, over| closed_shape_is_strip(&top(notch, over));
        assert!(strip(false, true), "the thickness applies to a strip");
        assert!(!strip(true, false) && !strip(true, true) && !strip(false, false));
    }

    #[test]
    fn island_settings_defaults_and_explicit_values() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| settings.section::<IslandSettings>(ID);
        assert_eq!(read(&settings).unwrap(), IslandSettings::default());
        assert!(IslandSettings::default().open_on_hover);
        assert_eq!(IslandSettings::default().hotkey, "");
        settings.set_key(ID, "open_on_hover", false);
        settings.set_key(ID, "hotkey", "ctrl+opt+cmd+i");
        settings.set_key(ID, "future", 1);
        let section = read(&settings).unwrap();
        assert!(!section.open_on_hover);
        assert_eq!(section.hotkey, "ctrl+opt+cmd+i");
        settings.set_key(ID, "open_on_hover", "yes");
        assert!(
            read(&settings).is_err(),
            "a wrong type is an error; the app uses the defaults"
        );
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    const RUNNING: &[&str] = &["clipboard", "audio"];

    #[test]
    fn shown_sections_follow_the_configured_order_not_the_shared_tab_order() {
        assert_eq!(
            shown_sections(Some(&ids(&["audio", "clipboard"])), RUNNING),
            ["audio", "clipboard"]
        );
        assert_eq!(
            shown_sections(Some(&ids(&["clipboard", "audio"])), &["audio", "clipboard"]),
            ["clipboard", "audio"],
            "the island's list decides"
        );
        assert_eq!(
            shown_sections(None, &["audio", "clipboard", "dictation"]),
            ["dictation", "clipboard", "audio"],
            "the default too"
        );
        assert_eq!(
            shown_sections(Some(&ids(&["audio"])), &["monitor", "audio", "clipboard"]),
            ["audio"],
            "only the chosen ones"
        );
    }

    #[test]
    fn unknown_ids_and_stopped_features_are_skipped() {
        assert_eq!(
            shown_sections(Some(&ids(&["timer", "audio"])), RUNNING),
            ["audio"]
        );
        assert_eq!(
            shown_sections(Some(&ids(&["clipboard", "audio"])), &["clipboard"]),
            ["clipboard"]
        );
        assert!(shown_sections(Some(&ids(&["audio"])), &[]).is_empty());
    }

    #[test]
    fn duplicates_in_the_config_show_once() {
        assert_eq!(
            shown_sections(Some(&ids(&["audio", "clipboard", "audio"])), RUNNING),
            ["audio", "clipboard"]
        );
    }

    #[test]
    fn an_absent_key_shows_dictation_agents_clipboard_and_audio() {
        assert_eq!(
            DEFAULT_SECTIONS,
            ["dictation", "agent_hub", "clipboard", "audio"]
        );
        assert_eq!(
            shown_sections(None, &["dictation", "clipboard", "audio"]),
            ["dictation", "clipboard", "audio"]
        );
        assert_eq!(
            shown_sections(None, &["clipboard", "agent_hub", "audio", "dictation"]),
            ["dictation", "agent_hub", "clipboard", "audio"],
            "the Agents tab right after dictation"
        );
        assert_eq!(
            shown_sections(
                None,
                &["clipboard", "audio", "monitor", "timer", "dictation"]
            ),
            ["dictation", "clipboard", "audio"],
            "only the three, dictation first whatever the tab order"
        );
        assert_eq!(
            shown_sections(None, &["monitor", "audio", "timer"]),
            ["audio"],
            "one of the three runs: only it, not an earlier tab"
        );
    }

    #[test]
    fn a_missing_feature_drops_out_of_the_default() {
        assert_eq!(
            shown_sections(None, &["dictation", "clipboard", "timer"]),
            ["dictation", "clipboard"],
            "no audio"
        );
        assert_eq!(
            shown_sections(None, &["clipboard", "monitor", "audio"]),
            ["clipboard", "audio"],
            "no dictation"
        );
        assert_eq!(
            shown_sections(None, &["timer", "dictation", "audio"]),
            ["dictation", "audio"],
            "no clipboard"
        );
    }

    #[test]
    fn none_of_the_three_runs_the_first_running_tab_shows() {
        assert_eq!(shown_sections(None, &["timer", "monitor"]), ["timer"]);
        assert_eq!(shown_sections(None, &["monitor"]), ["monitor"]);
        assert!(shown_sections(None, &[]).is_empty(), "nothing runs");
    }

    #[test]
    fn a_saved_list_is_kept_as_is() {
        let all = &["dictation", "clipboard", "audio", "timer"];
        assert_eq!(
            shown_sections(Some(&ids(&["audio"])), all),
            ["audio"],
            "not widened to the new default"
        );
        assert_eq!(
            shown_sections(Some(&ids(&["audio", "clipboard"])), all),
            ["audio", "clipboard"],
            "the old two-section default stays two, in its saved order"
        );
        assert_eq!(
            shown_sections(Some(&ids(&["timer"])), all),
            ["timer"],
            "none of the default ones"
        );
        assert_eq!(
            toggle_section(Some(&ids(&["audio"])), all, "timer", true),
            ids(&["audio", "timer"]),
            "a toggle starts from the saved list"
        );
        assert_eq!(
            toggle_section(None, all, "dictation", false),
            ids(&["agent_hub", "clipboard", "audio"]),
            "a toggle on an absent key starts from the default"
        );
    }

    #[test]
    fn an_explicit_key_wins_over_the_default() {
        assert!(
            shown_sections(Some(&[]), RUNNING).is_empty(),
            "an empty list shows nothing"
        );
        assert!(shown_sections(Some(&[]), &["timer"]).is_empty());
        assert_eq!(
            shown_sections(Some(&ids(&["timer"])), &["clipboard", "timer"]),
            ["timer"]
        );
        assert!(
            shown_sections(Some(&ids(&["audio"])), &["clipboard"]).is_empty(),
            "a configured section whose feature stopped is not replaced"
        );
    }

    #[test]
    fn toggling_appends_or_removes_and_keeps_other_ids() {
        assert_eq!(
            toggle_section(None, RUNNING, "timer", true),
            ids(&["dictation", "agent_hub", "clipboard", "audio", "timer"]),
            "a section added later goes after the defaults"
        );
        assert_eq!(
            toggle_section(None, RUNNING, "audio", false),
            ids(&["dictation", "agent_hub", "clipboard"])
        );
        let configured = ids(&["timer", "audio"]);
        assert_eq!(
            toggle_section(Some(&configured), RUNNING, "clipboard", true),
            ids(&["timer", "audio", "clipboard"])
        );
        assert_eq!(
            toggle_section(Some(&configured), RUNNING, "audio", false),
            ids(&["timer"])
        );
        assert_eq!(
            toggle_section(Some(&configured), RUNNING, "audio", true),
            ids(&["timer", "audio"]),
            "on twice: once"
        );
        let doubled = ids(&["audio", "audio"]);
        assert_eq!(
            toggle_section(Some(&doubled), RUNNING, "audio", false),
            Vec::<String>::new()
        );
        assert_eq!(
            toggle_section(Some(&[]), RUNNING, "timer", true),
            ids(&["timer"]),
            "an explicit empty list does not bring the default back"
        );
    }

    #[test]
    fn toggling_an_absent_key_keeps_the_defaults_whose_feature_is_off() {
        let running = &["clipboard", "timer"];
        let added = toggle_section(None, running, "timer", true);
        assert_eq!(
            added,
            ids(&["dictation", "agent_hub", "clipboard", "audio", "timer"])
        );
        assert_eq!(
            shown_sections(Some(&added), running),
            ["clipboard", "timer"]
        );
        assert_eq!(
            shown_sections(Some(&added), &["timer", "audio", "clipboard", "dictation"]),
            ["dictation", "clipboard", "audio", "timer"],
            "the defaults come back first when their features start"
        );
        assert_eq!(
            toggle_section(None, running, "clipboard", false),
            ids(&["dictation", "agent_hub", "audio"])
        );
        let fallback = toggle_section(None, &["monitor", "timer"], "timer", true);
        assert_eq!(
            fallback,
            ids(&[
                "dictation",
                "agent_hub",
                "clipboard",
                "audio",
                "monitor",
                "timer"
            ]),
            "the first running tab shown in place of the defaults stays"
        );
        assert_eq!(
            shown_sections(Some(&fallback), &["monitor", "timer"]),
            ["monitor", "timer"]
        );
    }

    #[test]
    fn dragging_the_island_tabs_reorders_its_own_list() {
        let all = &["dictation", "agent_hub", "clipboard", "audio", "timer"];
        assert_eq!(
            reordered_sections(None, all, &["clipboard", "dictation", "agent_hub", "audio"]),
            Some(ids(&["clipboard", "dictation", "agent_hub", "audio"]))
        );
        assert_eq!(
            reordered_sections(None, all, &["dictation", "agent_hub", "clipboard", "audio"]),
            Some(ids(&["dictation", "agent_hub", "clipboard", "audio"])),
            "an absent key is written once the user drags"
        );
        let saved = ids(&["audio", "timer", "monitor", "clipboard"]);
        assert_eq!(
            reordered_sections(Some(&saved), all, &["clipboard", "timer", "audio"]),
            Some(ids(&["clipboard", "timer", "monitor", "audio"])),
            "an id not shown (stopped or unknown) keeps its place"
        );
        assert_eq!(
            reordered_sections(Some(&saved), all, &["audio", "timer", "clipboard"]),
            None,
            "the same order: nothing to write"
        );
        assert_eq!(
            reordered_sections(
                Some(&ids(&["audio", "clipboard", "audio"])),
                all,
                &["clipboard", "audio"]
            ),
            Some(ids(&["clipboard", "audio"])),
            "a doubled id is written once"
        );
    }

    #[test]
    fn sections_round_trip_through_the_config() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| {
            settings.section::<IslandSettings>(ID).unwrap().sections
        };
        assert_eq!(read(&settings), None);
        settings.set_key(ID, "sections", ids(&["clipboard", "x"]));
        assert_eq!(read(&settings), Some(ids(&["clipboard", "x"])));
        settings.set_key(ID, "sections", Vec::<String>::new());
        assert_eq!(
            read(&settings),
            Some(Vec::new()),
            "empty is kept apart from absent"
        );
    }

    #[test]
    fn close_on_leave_defaults_on_with_one_second_and_clamps() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| settings.section::<IslandSettings>(ID);
        let section = read(&settings).unwrap();
        assert!(section.close_on_leave);
        assert_eq!(section.close_delay(), std::time::Duration::from_secs(1));
        settings.set_key(ID, "close_delay_ms", 50);
        assert_eq!(read(&settings).unwrap().close_delay().as_millis(), 200);
        settings.set_key(ID, "close_delay_ms", 9000);
        assert_eq!(read(&settings).unwrap().close_delay().as_millis(), 5000);
        settings.set_key(ID, "close_on_leave", false);
        assert!(!read(&settings).unwrap().close_on_leave);
        settings.set_key(ID, "close_delay_ms", "fast");
        assert!(
            read(&settings).is_err(),
            "a wrong type: the app uses the defaults"
        );
    }

    #[test]
    fn the_strip_thickness_defaults_to_three_and_clamps() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| {
            settings
                .section::<IslandSettings>(ID)
                .unwrap()
                .strip_thickness()
        };
        assert_eq!(read(&settings), 3.0);
        for (written, thickness) in [(2, 2.0), (5, 5.0), (1, 2.0), (99, 5.0), (-3, 2.0)] {
            settings.set_key(ID, "strip_thickness", written);
            assert_eq!(read(&settings), thickness, "{written}");
        }
        settings.set_key(ID, "strip_thickness", "thick");
        assert!(
            settings.section::<IslandSettings>(ID).is_err(),
            "a wrong type: the app uses the defaults"
        );
    }

    #[test]
    fn the_closed_island_switches_default_on_and_read_back() {
        let mut settings = toolcrab_core::Settings::default();
        let read =
            |settings: &toolcrab_core::Settings| settings.section::<IslandSettings>(ID).unwrap();
        let section = read(&settings);
        assert!(section.notify_copy && section.notify_volume && section.show_activities);
        settings.set_key(ID, "notify_copy", false);
        settings.set_key(ID, "notify_volume", false);
        settings.set_key(ID, "show_activities", false);
        let section = read(&settings);
        assert!(!section.notify_copy && !section.notify_volume && !section.show_activities);
        assert!(section.open_on_hover, "other keys keep their defaults");
    }

    #[test]
    fn pulse_for_attention_defaults_on_reads_back_and_falls_back_on_a_wrong_type() {
        let mut settings = toolcrab_core::Settings::default();
        let read =
            |settings: &toolcrab_core::Settings| settings.section::<IslandSettings>(ID).unwrap();
        assert!(read(&settings).pulse_for_attention);
        settings.set_key(ID, "pulse_for_attention", false);
        assert!(!read(&settings).pulse_for_attention);
        assert!(read(&settings).show_activities, "independent");
        settings.set_key(ID, "pulse_for_attention", "on");
        assert!(
            settings.section::<IslandSettings>(ID).is_err(),
            "a wrong type: the app uses the defaults"
        );
        let specs = super::settings(&[]);
        let spec = specs
            .iter()
            .find(|spec| spec.key == "pulse_for_attention")
            .unwrap();
        assert!(matches!(spec.kind, Kind::Bool));
        assert_eq!(spec.default, json!(true));
        assert!(
            toolcrab_core::setting::validate(spec, &json!(false)).is_ok()
                && toolcrab_core::setting::validate(spec, &json!("on")).is_err(),
            "only a bool"
        );
    }

    #[test]
    fn tray_attention_defaults_off_and_reads_back() {
        let mut settings = toolcrab_core::Settings::default();
        let read =
            |settings: &toolcrab_core::Settings| settings.section::<IslandSettings>(ID).unwrap();
        assert!(!read(&settings).tray_attention);
        settings.set_key(ID, "tray_attention", true);
        assert!(read(&settings).tray_attention);
        let specs = super::settings(&[]);
        let spec = specs
            .iter()
            .find(|spec| spec.key == "tray_attention")
            .unwrap();
        assert!(matches!(spec.kind, Kind::Bool));
        assert_eq!(spec.default, json!(false));
    }

    fn switched(key: Option<&'static str>) -> Notice {
        let notice = Notice::new("some.notice", toolcrab_core::notice::Glyph::Clipboard, "x");
        match key {
            Some(key) => notice.island_switch(key),
            None => notice,
        }
    }

    #[test]
    fn a_notice_shows_while_the_switch_it_names_is_on() {
        let mut settings = IslandSettings::default();
        let copy = switched(Some("notify_copy"));
        let volume = switched(Some("notify_volume"));
        assert!(settings.allows(&copy) && settings.allows(&volume));
        settings.notify_copy = false;
        assert!(!settings.allows(&copy));
        assert!(settings.allows(&volume), "independent");
        settings.notify_volume = false;
        assert!(!settings.allows(&volume));
        settings.notify_copy = true;
        assert!(settings.allows(&copy) && !settings.allows(&volume));
    }

    #[test]
    fn a_notice_without_a_switch_or_with_a_non_notice_key_always_shows() {
        let settings = IslandSettings {
            notify_copy: false,
            notify_volume: false,
            show_activities: false,
            open_on_hover: false,
            ..IslandSettings::default()
        };
        assert!(settings.allows(&switched(None)));
        for key in [
            "",
            "show_activities",
            "open_on_hover",
            "notify_snippets",
            "Notify_copy",
        ] {
            assert!(settings.allows(&switched(Some(key))), "{key:?}");
        }
    }

    #[test]
    fn every_notice_switch_is_a_bool_setting_of_the_island() {
        let specs = settings(&[]);
        for key in NOTICE_SWITCHES {
            let spec = specs.iter().find(|spec| spec.key == key).unwrap();
            assert!(matches!(spec.kind, Kind::Bool), "{key}");
            let defaults = IslandSettings::default();
            assert_eq!(defaults.notice_switch(key), Some(true), "{key} defaults on");
        }
        assert_eq!(
            IslandSettings::default().notice_switch("show_activities"),
            None
        );
    }

    #[test]
    fn open_delay_defaults_to_0_75_seconds_and_clamps() {
        let mut settings = toolcrab_core::Settings::default();
        let read = |settings: &toolcrab_core::Settings| settings.section::<IslandSettings>(ID);
        assert_eq!(read(&settings).unwrap().open_delay_ms, 750);
        assert_eq!(
            read(&settings).unwrap().open_delay(),
            std::time::Duration::from_millis(750)
        );
        for (ms, expected) in [
            (-1, 100),
            (0, 100),
            (99, 100),
            (100, 100),
            (101, 101),
            (800, 800),
            (2999, 2999),
            (3000, 3000),
            (3001, 3000),
            (i64::MAX, 3000),
        ] {
            settings.set_key(ID, "open_delay_ms", ms);
            assert_eq!(
                read(&settings).unwrap().open_delay().as_millis(),
                expected,
                "{ms}"
            );
        }
        settings.set_key(ID, "open_delay_ms", "slow");
        assert!(
            read(&settings).is_err(),
            "a wrong type: the app uses the defaults"
        );
    }

    #[test]
    fn without_a_global_pointer_the_island_closes_on_leave_and_needs_no_hover_key() {
        use toolcrab_platform::{Capabilities, Capability, Support};
        let global = Capabilities::ALL;
        let local = Capabilities::ALL.with(Capability::GlobalPointer, Support::Absent);
        let limited = Capabilities::NONE.with(
            Capability::GlobalPointer,
            Support::Limited("platform.limited.x"),
        );
        let settings = |close_on_leave: bool, hover_modifier: &str| IslandSettings {
            close_on_leave,
            hover_modifier: hover_modifier.into(),
            ..IslandSettings::default()
        };
        let off = settings(false, "option");
        assert!(!off.closes_on_leave(&global), "as set");
        assert!(!off.closes_on_leave(&limited), "a limit keeps the watch");
        assert!(
            off.closes_on_leave(&local),
            "no click outside could close it"
        );
        assert!(settings(true, "none").closes_on_leave(&local));
        assert!(settings(true, "none").closes_on_leave(&global));
        assert_eq!(off.hover_key(&global), Some(ModifierKey::Option));
        assert_eq!(off.hover_key(&limited), Some(ModifierKey::Option));
        assert_eq!(off.hover_key(&local), None, "held keys cannot be read");
        assert_eq!(settings(true, "none").hover_key(&global), None);
        assert_eq!(
            settings(false, "fn").hover_key(&global).is_some(),
            !cfg!(target_os = "windows"),
            "Windows never sees Fn"
        );
    }

    #[test]
    fn the_settings_offer_only_the_hover_keys_this_system_can_read() {
        let words: Vec<_> = readable_hover_modifier_choices()
            .into_iter()
            .map(|(word, _)| word)
            .collect();
        for word in ["none", "option", "control", "command", "shift"] {
            assert!(words.contains(&word), "{word}");
        }
        assert_eq!(words.contains(&"fn"), !cfg!(target_os = "windows"));
        assert_eq!(words.len(), if cfg!(target_os = "windows") { 5 } else { 6 });
    }

    #[test]
    fn activities_show_in_the_tray_unless_the_setting_says_island() {
        let read = |value: Option<&str>| {
            let mut settings = toolcrab_core::Settings::default();
            if let Some(value) = value {
                settings.set_key(ID, "activities_in", value);
            }
            settings.section::<IslandSettings>(ID).unwrap()
        };
        assert_eq!(IslandSettings::default().activities_in, "tray");
        assert!(!read(None).activities_in_island());
        assert!(read(Some("island")).activities_in_island());
        assert!(!read(Some("tray")).activities_in_island());
        assert!(!read(Some("elsewhere")).activities_in_island());
        for word in ACTIVITIES_IN_CHOICES {
            assert_eq!(read(Some(word)).activities_in, word);
        }
    }

    #[test]
    fn every_hover_modifier_value_parses_and_unknown_means_none() {
        let mut settings = toolcrab_core::Settings::default();
        let read =
            |settings: &toolcrab_core::Settings| settings.section::<IslandSettings>(ID).unwrap();
        assert_eq!(read(&settings).hover_modifier, "none");
        assert_eq!(read(&settings).hover_modifier(), None);
        let expected = [
            None,
            Some(ModifierKey::Option),
            Some(ModifierKey::Control),
            Some(ModifierKey::Command),
            Some(ModifierKey::Shift),
            Some(ModifierKey::Fn),
        ];
        for ((value, _), key) in HOVER_MODIFIER_CHOICES.into_iter().zip(expected) {
            settings.set_key(ID, "hover_modifier", value);
            assert_eq!(read(&settings).hover_modifier(), key, "{value}");
        }
        for unknown in ["", "alt", "Option", " shift", "cmd", "hyper"] {
            settings.set_key(ID, "hover_modifier", unknown);
            assert_eq!(read(&settings).hover_modifier(), None, "{unknown:?}");
        }
        settings.set_key(ID, "hover_modifier", "shift");
        let section = read(&settings);
        assert!(section.open_on_hover, "other keys keep their defaults");
        assert_eq!(section.open_delay_ms, 750);
        assert_eq!(section.close_delay_ms, 1000);
        settings.set_key(ID, "hover_modifier", 1);
        assert!(
            settings.section::<IslandSettings>(ID).is_err(),
            "a wrong type: the app uses the defaults, so no key"
        );
        assert_eq!(IslandSettings::default().hover_modifier(), None);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_debug_notice_is_listed_only_when_asked_for() {
        assert!(debug_commands(false).is_empty());
        let specs = debug_commands(true);
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, DEBUG_NOTICE);
        assert!(toolcrab_core::validate_args(&specs[0], &serde_json::json!({})).is_err());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_debug_notice_posts_text_detail_or_a_meter() {
        use std::sync::{Arc, Mutex};
        use toolcrab_core::notice::{Detail, Glance, Glyph};
        let notifier = Notifier::default();
        let got: Arc<Mutex<Vec<Glance>>> = Arc::default();
        let sink = got.clone();
        notifier.connect(Box::new(move |glance| sink.lock().unwrap().push(glance)));
        let mut feature = IslandFeature::new(notifier);
        for args in [
            serde_json::json!({ "text": "Hi" }),
            serde_json::json!({ "text": "Hi", "detail": "there" }),
            serde_json::json!({ "text": "Vol", "percent": 150 }),
        ] {
            feature.handle(Command::new(DEBUG_NOTICE, args)).unwrap();
        }
        let got = got.lock().unwrap();
        let notices: Vec<_> = got
            .iter()
            .map(|glance| match glance {
                Glance::Notice(notice) => {
                    (notice.text.clone(), notice.glyph, notice.detail.clone())
                }
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            notices,
            [
                ("Hi".into(), Glyph::Clipboard, None),
                (
                    "Hi".into(),
                    Glyph::Clipboard,
                    Some(Detail::Text("there".into()))
                ),
                ("Vol".into(), Glyph::Speaker, Some(Detail::Meter(1.0))),
            ]
        );
    }

    #[test]
    fn the_feature_has_no_commands_without_the_debug_switch() {
        let mut feature = IslandFeature::default();
        #[cfg(debug_assertions)]
        assert!(debug_commands(false).is_empty());
        #[cfg(not(debug_assertions))]
        assert!(feature.commands().is_empty());
        assert!(feature.start().is_ok());
        assert!(
            feature
                .handle(Command::new("island.x", serde_json::json!({})))
                .is_err()
        );
    }
}
