//! The Agents page: how to connect an MCP client, the switches about agents and the newest
//! rows of the agent log. Hand-written: copy blocks and the log are no setting controls.

use std::sync::OnceLock;

use gpui::prelude::*;
use gpui::{App, SharedString, div};
use gpui_component::clipboard::Clipboard;
use gpui_component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::setting::{self, Place, SettingSpec};
use toolcrab_platform::{Capabilities, Capability};
use toolcrab_ui::settings_page::{setting_description, setting_label, setting_restart};
use toolcrab_ui::t;

use crate::settings;

/// Rows of the agent log the Agents page shows.
const RECENT_ROWS: usize = 5;

/// The Agents page: how to connect an MCP client, the switches about agents and the newest
/// rows of the agent log.
pub(super) fn agents_page(title: String, capabilities: &Capabilities, cx: &App) -> SettingPage {
    let cli = cli_path();
    let command = SharedString::from(claude_code_command(cli));
    let config = SharedString::from(desktop_config(cli));
    let switches = offered_switches(capabilities).into_iter().map(|spec| {
        let description = switch_description(&spec);
        let (read, name) = (spec.clone(), spec.name());
        let field = SettingField::switch(
            move |cx| agent_switch_on(&read, settings::get(cx)),
            move |on, cx| super::store(&name, json!(on), cx),
        );
        SettingItem::new(setting_label(&spec.name()), field).description(description)
    });
    let recent = crate::agent_log::recent_labels(RECENT_ROWS, cx);
    let muted = cx.theme().muted_foreground;
    SettingPage::new(title)
        .description(t!("settings.agents.intro"))
        .group(
            SettingGroup::new()
                .title(t!("settings.agents.claude_code"))
                .description(t!("settings.agents.claude_code_description"))
                .item(SettingItem::render(move |_, _, cx| {
                    copy_block("copy-claude-code", command.clone(), cx)
                })),
        )
        .group(
            SettingGroup::new()
                .title(t!("settings.agents.desktop"))
                .description(t!("settings.agents.desktop_description"))
                .item(SettingItem::render(move |_, _, cx| {
                    copy_block("copy-desktop-config", config.clone(), cx)
                })),
        )
        .group(
            SettingGroup::new()
                .title(t!("settings.agents.switches"))
                .description(t!("settings.agents.switches_description"))
                .items(switches),
        )
        .group(
            SettingGroup::new()
                .title(t!("settings.agents.recent"))
                .description(t!("settings.agents.recent_description"))
                .item(SettingItem::render(move |_, _, cx| {
                    let mono = cx.theme().mono_font_family.clone();
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_1()
                        .text_xs()
                        .font_family(mono)
                        .when(recent.is_empty(), |this| {
                            this.text_color(muted)
                                .child(crate::agent_log::empty_label())
                        })
                        .children(recent.iter().map(|line| div().child(line.clone())))
                })),
        )
}

/// Read-only monospace `text` that wraps inside the page, and a copy button.
pub(super) fn copy_block(
    id: &'static str,
    text: SharedString,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .p_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .child(text.clone()),
        )
        .child(
            div().flex_none().child(
                Clipboard::new(id)
                    .value(text)
                    .tooltip(toolcrab_ui::tooltip::text(t!("settings.agents.copy"))),
            ),
        )
}

/// The registry description of agent switch `spec`, with when a change takes effect when it
/// does not at once, in the user's language.
pub(super) fn switch_description(spec: &SettingSpec) -> String {
    let name = spec.name();
    match spec.restart {
        Some(_) => t!(
            "settings.agents.switch_description",
            description = setting_description(&name),
            restart = setting_restart(&name),
        ),
        None => setting_description(&name),
    }
}

/// The settings registry's switches on the Agents page, `[agents]` first.
pub(super) fn agent_switches() -> Vec<SettingSpec> {
    let mut specs: Vec<SettingSpec> = crate::settings_commands::all(&[], false)
        .into_iter()
        .filter(
            |spec| matches!(spec.place, Place::Settings { page } if page == setting::AGENTS_PAGE),
        )
        .collect();
    specs.sort_by_key(|spec| spec.section != setting::AGENTS);
    specs
}

/// The agent switches shown where the session offers `capabilities`.
pub(super) fn offered_switches(capabilities: &Capabilities) -> Vec<SettingSpec> {
    agent_switches()
        .into_iter()
        .filter(|spec| capabilities.offers(switch_needs(spec)))
        .collect()
}

/// The capability agent switch `spec` needs: that of the feature whose data or actions it opens
/// to agents (the passwords are the clipboard's), none for a switch of no one feature.
pub(super) fn switch_needs(spec: &SettingSpec) -> Option<Capability> {
    match (spec.section, spec.key) {
        (setting::AGENTS, setting::REVEAL_PASSWORDS) => crate::features::needs("clipboard"),
        (section, _) => crate::features::needs(section),
    }
}

/// Whether the agent switch `spec` is on as the agent guard reads it: a broken `[agents]` or
/// `[processes]` section turns all its switches off there, so the switch shows off too.
pub(super) fn agent_switch_on(spec: &SettingSpec, settings: &toolcrab_core::Settings) -> bool {
    match (spec.section, spec.key) {
        (setting::AGENTS, setting::PRIVACY_WRITE) => setting::privacy_write(settings),
        (setting::AGENTS, setting::REVEAL_PASSWORDS) => setting::reveal_passwords(settings),
        ("processes", "agent_stop") => toolcrab_processes::agent_stop(settings),
        _ => setting::read(settings, spec) == json!(true),
    }
}

/// The running `toolcrab` binary, which is also the CLI and the MCP server (in a bundle
/// `Toolcrab.app/Contents/MacOS/toolcrab`); `toolcrab` (found through `PATH`) when unknown.
pub(super) fn cli_path() -> &'static str {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| {
        std::env::current_exe()
            .map(|path| path.canonicalize().unwrap_or(path))
            .map_or_else(
                |_| "toolcrab".into(),
                |path| path.to_string_lossy().into_owned(),
            )
    })
}

/// `text` as one POSIX shell word: as it is when it holds only characters no shell treats
/// specially, else in single quotes.
pub(super) fn shell_quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+,:@%=".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The command that adds Toolcrab's MCP server to Claude Code for every project.
pub(super) fn claude_code_command(cli: &str) -> String {
    format!(
        "claude mcp add --scope user toolcrab -- {} mcp",
        shell_quoted(cli)
    )
}

/// The `mcpServers` entry for `claude_desktop_config.json` and clients that read the same shape.
pub(super) fn desktop_config(cli: &str) -> String {
    let config = json!({ "mcpServers": { "toolcrab": { "command": cli, "args": ["mcp"] } } });
    serde_json::to_string_pretty(&config).unwrap_or_default()
}
