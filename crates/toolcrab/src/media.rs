//! Media controls: play / pause, next and previous, sent like the keyboard's media keys to
//! whatever macOS treats as the current player. macOS gives apps no track information, so
//! there is none here. A feature (commands, CLI, MCP) and one quick-strip item of three buttons.

use anyhow::{Result, bail};
use gpui::prelude::*;
use gpui::{App, Context, Entity, Subscription, Window, div, px};
use serde_json::{Value, json};
use toolcrab_audio::ui::AudioModel;
use toolcrab_core::{Command, CommandSpec, Feature};
use toolcrab_platform::{MediaKey, MediaKeyError};
use toolcrab_ui::{Lucide, QuickItem, tokens};

pub const ID: &str = "media";
pub const PLAY_PAUSE: &str = "media.play_pause";
pub const NEXT: &str = "media.next";
pub const PREVIOUS: &str = "media.previous";
pub const QUICK_ID: &str = "media";

const ACTS_ON: &str = "Acts on whatever macOS treats as the current player, like the keyboard's \
                       media keys; returns no track information.";
const NEEDS_ACCESS: &str = "Allow Accessibility to use the media buttons";

/// Sends a media key (the system in the app, a fake in tests).
pub type SendKey = Box<dyn Fn(MediaKey) -> Result<(), MediaKeyError>>;

pub struct MediaFeature {
    send: SendKey,
}

impl Default for MediaFeature {
    fn default() -> Self {
        Self {
            send: Box::new(toolcrab_platform::send_media_key),
        }
    }
}

/// The key a command sends.
pub fn key_for(command: &str) -> Option<MediaKey> {
    match command {
        PLAY_PAUSE => Some(MediaKey::PlayPause),
        NEXT => Some(MediaKey::Next),
        PREVIOUS => Some(MediaKey::Previous),
        _ => None,
    }
}

impl Feature for MediaFeature {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Media controls"
    }

    fn description(&self) -> &'static str {
        "macOS does not let apps read track details. Toolcrab can send play / pause, next and \
         previous like the media keys."
    }

    fn start(&mut self) -> Result<()> {
        Ok(())
    }

    fn stop(&mut self) {}

    fn commands(&self) -> Vec<CommandSpec> {
        [
            (PLAY_PAUSE, "Play or pause."),
            (NEXT, "Skip to the next track."),
            (PREVIOUS, "Go to the previous track."),
        ]
        .into_iter()
        .map(|(name, what)| CommandSpec::without_params(name, &format!("{what} {ACTS_ON}")))
        .collect()
    }

    fn handle(&mut self, command: Command) -> Result<Value> {
        let Some(key) = key_for(&command.name) else {
            bail!("unknown command `{}`", command.name);
        };
        (self.send)(key).map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(json!({ "sent": command.name.trim_start_matches("media.") }))
    }
}

/// One of the three buttons: id, icon, tooltip and the command it runs.
pub const BUTTONS: [(&str, Lucide, &str, &str); 3] = [
    (
        "quick-media-previous",
        Lucide::SkipBack,
        "Previous",
        PREVIOUS,
    ),
    ("quick-media-play", Lucide::Play, "Play / Pause", PLAY_PAUSE),
    ("quick-media-next", Lucide::SkipForward, "Next", NEXT),
];

/// The group's width: three toggles and the gaps between them.
pub fn group_width() -> f32 {
    3.0 * tokens::QUICK_TOGGLE_WIDTH + 2.0 * tokens::QUICK_GAP
}

/// The tooltip of a button: its action, or why it is dimmed.
pub fn tooltip(action: &str, allowed: bool) -> String {
    if allowed {
        format!("{action} ({})", toolcrab_ui::sortable::DRAG_HINT)
    } else {
        NEEDS_ACCESS.into()
    }
}

/// The play button's action, naming the apps that play now (each once, in their order).
pub fn play_action(playing: &[&str]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for name in playing {
        if !names.contains(name) {
            names.push(name);
        }
    }
    match names.as_slice() {
        [] => "Play / Pause".into(),
        names => format!("Play / Pause — {}", names.join(", ")),
    }
}

/// The quick-strip item: previous, play / pause and next in one group (it drags as one).
pub fn quick_item(cx: &mut App) -> QuickItem {
    let audio = cx.global::<crate::AudioUi>().0.clone();
    let view = cx.new(|cx| MediaButtons {
        _audio: cx.observe(&audio, |_, _, cx| cx.notify()),
        audio,
    });
    QuickItem {
        id: QUICK_ID,
        title: "Media controls",
        view: view.into(),
        width: group_width(),
    }
}

struct MediaButtons {
    /// For the names of the playing apps.
    audio: Entity<AudioModel>,
    _audio: Subscription,
}

impl Render for MediaButtons {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Read at every draw, so coming back from System Settings shows the new state.
        let allowed = toolcrab_platform::accessibility_granted();
        let playing: Vec<&str> = self
            .audio
            .read(cx)
            .apps()
            .iter()
            .filter(|app| app.playing)
            .map(|app| app.name.as_str())
            .collect();
        let play = play_action(&playing);
        div()
            .flex()
            .gap(px(tokens::QUICK_GAP))
            .when(!allowed, |this| this.opacity(0.5))
            .children(BUTTONS.map(|(id, icon, action, command)| {
                let action = if command == PLAY_PAUSE {
                    play.as_str()
                } else {
                    action
                };
                toolcrab_ui::quick_toggle(id, icon, false, false, "")
                    .tooltip(tooltip(action, allowed))
                    .on_click(move |_, _, cx| {
                        if allowed {
                            crate::dispatch(Command::new(command, json!({})), cx);
                        } else {
                            toolcrab_platform::request_accessibility();
                        }
                    })
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn feature(result: Result<(), MediaKeyError>) -> (MediaFeature, Rc<RefCell<Vec<MediaKey>>>) {
        let sent: Rc<RefCell<Vec<MediaKey>>> = Rc::default();
        let log = sent.clone();
        let feature = MediaFeature {
            send: Box::new(move |key| {
                log.borrow_mut().push(key);
                result.clone()
            }),
        };
        (feature, sent)
    }

    #[test]
    fn each_command_sends_its_key() {
        let (mut feature, sent) = feature(Ok(()));
        for name in [PLAY_PAUSE, NEXT, PREVIOUS] {
            feature.handle(Command::new(name, json!({}))).unwrap();
        }
        assert_eq!(
            *sent.borrow(),
            [MediaKey::PlayPause, MediaKey::Next, MediaKey::Previous]
        );
        assert!(
            feature
                .handle(Command::new("media.stop", json!({})))
                .is_err()
        );
        assert_eq!(key_for("media.stop"), None);
    }

    #[test]
    fn without_accessibility_the_command_says_so() {
        let (mut feature, _) = feature(Err(MediaKeyError::NeedsAccessibility));
        let error = feature.handle(Command::new(NEXT, json!({}))).unwrap_err();
        assert!(format!("{error}").contains("Accessibility"), "{error}");
    }

    #[test]
    fn the_descriptions_say_what_the_commands_do_not_do() {
        let (feature, _) = feature(Ok(()));
        let specs = feature.commands();
        assert_eq!(specs.len(), 3);
        assert!(
            specs
                .iter()
                .all(|spec| spec.description.contains("no track information"))
        );
    }

    #[test]
    fn the_group_has_three_buttons_and_dims_without_permission() {
        let actions: Vec<&str> = BUTTONS.iter().map(|(_, _, action, _)| *action).collect();
        assert_eq!(actions, ["Previous", "Play / Pause", "Next"]);
        assert_eq!(
            group_width(),
            3.0 * tokens::QUICK_TOGGLE_WIDTH + 2.0 * tokens::QUICK_GAP
        );
        assert_eq!(tooltip("Next", false), NEEDS_ACCESS);
        assert!(tooltip("Next", true).starts_with("Next"));
    }

    #[test]
    fn the_play_tooltip_names_each_playing_app_once() {
        assert_eq!(play_action(&[]), "Play / Pause", "nothing plays");
        assert_eq!(
            play_action(&["Google Chrome"]),
            "Play / Pause — Google Chrome"
        );
        assert_eq!(
            play_action(&["Music", "Google Chrome", "Music"]),
            "Play / Pause — Music, Google Chrome"
        );
        assert_eq!(
            tooltip(&play_action(&["Music"]), false),
            NEEDS_ACCESS,
            "without permission the names give way"
        );
    }
}
