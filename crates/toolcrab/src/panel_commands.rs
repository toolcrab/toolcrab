//! The one list of commands that close the panels (the popover, the island, the launcher window)
//! when the user runs them there ([`toolcrab_ui::host::dispatch_from`]): after them the user's
//! attention moves elsewhere. Every other command keeps them open; from the main window, the CLI or
//! an agent no command closes anything.

/// Commands after which the panel they were sent from closes.
const LEAVE: &[&str] = &[
    "clipboard.copy",
    "color.pick",
    "dictation.paste",
    "dictation.review_continue",
    "dictation.review_paste",
    "dictation.start",
    "dictation.stop",
    "dictation.toggle",
    "launcher.open",
    "read_aloud.read_selection",
    "window.open",
];

/// Whether command `name` sent from a panel closes them ([`LEAVE`]).
pub fn leaves_panels(name: &str) -> bool {
    LEAVE.contains(&name)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// Commands the user repeats or adjusts in place, or that panels never send: they keep
    /// the panels open. With `LEAVE` it names every command, so a new one must be placed.
    const STAY: &[&str] = &[
        "agents.log",
        "agents.permit",
        "app.quit",
        "attention.list",
        "events.list",
        "toolcrab.capabilities",
        "island.close",
        "island.open",
        "island.status",
        "launcher_window.close",
        "launcher_window.open",
        "popover.close",
        "popover.open",
        "window.close",
        "update.cancel",
        "update.check",
        "update.install",
        "update.later",
        "update.restart",
        "update.skip",
        "update.status",
        "audio.app_output",
        "audio.balance",
        "audio.device_balance",
        "audio.equalizer",
        "audio.list",
        "audio.master_equalizer",
        "audio.mic_mute",
        "audio.mute",
        "audio.mute_all",
        "audio.outputs",
        "audio.preset_delete",
        "audio.preset_rename",
        "audio.preset_save",
        "audio.presets",
        "audio.reset",
        "audio.set",
        "audio.set_output",
        "audio.status",
        "awake.set",
        "awake.status",
        "clipboard.app_rule",
        "clipboard.apps",
        "clipboard.clear",
        "clipboard.delete",
        "clipboard.get",
        "clipboard.list",
        "clipboard.pin",
        "clipboard.select_app",
        "clipboard.unpin",
        "color.clear",
        "color.contrast",
        "color.convert",
        "color.copy",
        "color.current",
        "color.history",
        "color.pick_status",
        "color.remove",
        "color.set",
        "dictation.action_add",
        "dictation.action_cancel",
        "dictation.action_remove",
        "dictation.action_reset",
        "dictation.action_run",
        "dictation.action_update",
        "dictation.actions",
        "dictation.copy",
        "dictation.delete",
        "dictation.delete_prompts",
        "dictation.discard",
        "dictation.dismiss_language_hint",
        "dictation.edit",
        "dictation.get",
        "dictation.list",
        "dictation.model_cancel",
        "dictation.model_delete",
        "dictation.model_download",
        "dictation.note_close",
        "dictation.pause",
        "dictation.play",
        "dictation.play_stop",
        "dictation.probe_cancel",
        "dictation.probe_start",
        "dictation.probe_stop",
        "dictation.replacement_add",
        "dictation.replacement_builtin",
        "dictation.replacement_remove",
        "dictation.replacements",
        "dictation.resume",
        "dictation.retry",
        "dictation.review_close",
        "dictation.review_copy",
        "dictation.review_hold",
        "dictation.status",
        "dictation.tag_add",
        "dictation.tag_delete",
        "dictation.tag_remove",
        "dictation.tag_rename",
        "dictation.tags",
        "dictation.text_model_cancel",
        "dictation.text_model_delete",
        "dictation.text_model_download",
        "dictation.undo",
        "dictation.voice_command_add",
        "dictation.voice_command_remove",
        "dictation.voice_command_update",
        "dictation.voice_commands",
        "dictation.voice_phrase_add",
        "dictation.voice_phrase_remove",
        "dictation.voice_phrases",
        "homebrew.outdated",
        "homebrew.refresh",
        "launcher.list",
        "launcher.open_status",
        "media.next",
        "media.play_pause",
        "media.previous",
        "monitor.status",
        "processes.list",
        "processes.ports",
        "processes.stop",
        "read_aloud.model_cancel",
        "read_aloud.model_delete",
        "read_aloud.model_download",
        "read_aloud.pause",
        "read_aloud.play_sample",
        "read_aloud.previous",
        "read_aloud.read_clipboard",
        "read_aloud.read_result",
        "read_aloud.repeat",
        "read_aloud.resume",
        "read_aloud.seek",
        "read_aloud.status",
        "read_aloud.stop",
        "report.open",
        "settings.get",
        "settings.list",
        "settings.reset",
        "settings.set",
        "text.model_cancel",
        "text.model_delete",
        "text.model_download",
        "text.status",
        "timer.add",
        "timer.cancel",
        "timer.dismiss",
        "timer.list",
        "timer.pause",
        "timer.pin",
        "timer.restart",
        "timer.resume",
        "timer.start",
        "timer.unpin",
        "widgets.add",
        "widgets.list",
        "widgets.move",
        "widgets.remove",
        "widgets.wide",
    ];

    fn every_command() -> BTreeSet<String> {
        crate::all_features()
            .features
            .iter()
            .flat_map(|feature| feature.commands())
            .chain(crate::settings_commands::app_specs())
            .map(|spec| spec.name)
            .collect()
    }

    #[test]
    fn every_command_is_placed_in_exactly_one_list() {
        let all = every_command();
        let unplaced: Vec<&String> = all
            .iter()
            .filter(|name| !LEAVE.contains(&name.as_str()) && !STAY.contains(&name.as_str()))
            .collect();
        assert!(unplaced.is_empty(), "place in LEAVE or STAY: {unplaced:?}");
        let both: Vec<&&str> = LEAVE.iter().filter(|name| STAY.contains(name)).collect();
        assert!(both.is_empty(), "in both lists: {both:?}");
        let unknown: Vec<&&str> = LEAVE
            .iter()
            .chain(STAY)
            .filter(|name| !all.contains(**name))
            .collect();
        assert!(unknown.is_empty(), "no such command: {unknown:?}");
    }

    #[test]
    fn only_the_listed_commands_leave() {
        assert!(leaves_panels("dictation.review_continue"));
        assert!(leaves_panels("color.pick"));
        assert!(leaves_panels("launcher.open"));
        assert!(
            leaves_panels("read_aloud.read_selection"),
            "the selection is read without them"
        );
        assert!(
            !leaves_panels("read_aloud.read_clipboard"),
            "the panels stay open so Stop reading can show there"
        );
        assert!(!leaves_panels("audio.volume"));
        assert!(!leaves_panels("timer.start"));
        assert!(!leaves_panels("dictation.copy"));
        assert!(!leaves_panels(""));
        assert!(!leaves_panels("dictation.toggle "), "only the exact name");
    }
}
