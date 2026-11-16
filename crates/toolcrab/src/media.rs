//! Media controls: play / pause, next and previous, sent like the keyboard's media keys to
//! whatever macOS treats as the current player. macOS gives apps no track information, so
//! there is none here. A feature (commands, CLI, MCP) and one quick-strip item of three buttons.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use gpui::prelude::*;
use gpui::{App, Context, Entity, Subscription, Task, Window, div, px};
use serde_json::{Value, json};
use toolcrab_audio::ui::AudioModel;
use toolcrab_core::{Command, CommandSpec, Feature};
use toolcrab_platform::{MediaKey, MediaKeyError};
use toolcrab_ui::{Lucide, QuickItem, QuickKind, QuickShape, tokens};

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

/// The quick item's shape: always a group.
pub fn quick_shape() -> QuickShape {
    QuickShape {
        kind: QuickKind::Group,
        width: group_width(),
    }
}

/// The tooltip of a button: its action, or why it is dimmed.
pub fn tooltip(action: &str, allowed: bool) -> String {
    if allowed {
        format!("{action} ({})", toolcrab_ui::sortable::DRAG_HINT)
    } else {
        NEEDS_ACCESS.into()
    }
}

/// How long a click's guess at the play state holds without news from the audio model.
pub const OPTIMISTIC_FOR: Duration = Duration::from_secs(5);

/// A click's guess at the play state, shown until the audio model catches up.
#[derive(Clone, Copy, Debug)]
pub struct Optimistic {
    /// Whether something plays after the click.
    pub playing: bool,
    /// When the click happened.
    pub at: Instant,
    /// Whether the audio model said something plays at the click.
    pub seen: bool,
}

/// Whether the middle button shows Pause; `None` with the audio feature off. `audio` is
/// whether an app plays. A click's guess wins until the audio state differs from the one
/// seen at the click or `OPTIMISTIC_FOR` passes.
pub fn shows_pause(
    audio: Option<bool>,
    optimistic: Option<Optimistic>,
    now: Instant,
) -> Option<bool> {
    let audio = audio?;
    Some(match optimistic {
        Some(guess)
            if guess.seen == audio && now.saturating_duration_since(guess.at) < OPTIMISTIC_FOR =>
        {
            guess.playing
        }
        _ => audio,
    })
}

/// The play button's action (`verb`), naming the apps that play now (each once, in their order).
pub fn play_action(verb: &str, playing: &[&str]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for name in playing {
        if !names.contains(name) {
            names.push(name);
        }
    }
    match names.as_slice() {
        [] => verb.into(),
        names => format!("{verb} — {}", names.join(", ")),
    }
}

/// The quick-strip item: previous, play / pause and next in one group (it drags as one).
pub fn quick_item(cx: &mut App) -> QuickItem {
    let audio = cx.global::<crate::AudioUi>().0.clone();
    let view = cx.new(|cx| MediaButtons {
        _audio: cx.observe(&audio, |this: &mut MediaButtons, audio, cx| {
            let playing = any_playing(&audio, cx);
            if this.optimistic.is_some_and(|guess| guess.seen != playing) {
                this.optimistic = None;
            }
            cx.notify();
        }),
        audio,
        optimistic: None,
        _expire: None,
    });
    QuickItem {
        id: QUICK_ID,
        title: "Media controls",
        view: view.into(),
        shape: quick_shape(),
    }
}

struct MediaButtons {
    /// For the names of the playing apps.
    audio: Entity<AudioModel>,
    _audio: Subscription,
    /// The last click's guess, cleared when the audio state changes.
    optimistic: Option<Optimistic>,
    /// Redraws when the guess runs out.
    _expire: Option<Task<()>>,
}

fn any_playing(audio: &Entity<AudioModel>, cx: &App) -> bool {
    audio.read(cx).apps().iter().any(|app| app.playing)
}

impl MediaButtons {
    /// Whether an app plays, `None` with the audio feature off.
    fn audio_playing(&self, cx: &App) -> Option<bool> {
        cx.global::<crate::Features>()
            .0
            .is_running("audio")
            .then(|| any_playing(&self.audio, cx))
    }

    /// The play / pause key went out: show the opposite at once, the audio model reports late.
    fn clicked(&mut self, cx: &mut Context<Self>) {
        let audio = self.audio_playing(cx);
        let now = Instant::now();
        let (Some(seen), Some(pause)) = (audio, shows_pause(audio, self.optimistic, now)) else {
            return;
        };
        self.optimistic = Some(Optimistic {
            playing: !pause,
            at: now,
            seen,
        });
        self._expire = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OPTIMISTIC_FOR).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
        cx.notify();
    }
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
        let (play_icon, verb) =
            match shows_pause(self.audio_playing(cx), self.optimistic, Instant::now()) {
                Some(true) => (Lucide::Pause, "Pause"),
                Some(false) => (Lucide::Play, "Play"),
                None => (Lucide::Play, "Play / Pause"),
            };
        let play = play_action(verb, &playing);
        let view = cx.entity().downgrade();
        div()
            .flex()
            .gap(px(tokens::QUICK_GAP))
            .when(!allowed, |this| this.opacity(0.5))
            .children(BUTTONS.map(|(id, icon, action, command)| {
                let (icon, action) = if command == PLAY_PAUSE {
                    (play_icon, play.as_str())
                } else {
                    (icon, action)
                };
                let view = view.clone();
                toolcrab_ui::quick_toggle(id, icon, false, false, "")
                    .tooltip(tooltip(action, allowed))
                    .on_click(move |_, _, cx| {
                        if allowed {
                            if crate::dispatch(Command::new(command, json!({})), cx)
                                && command == PLAY_PAUSE
                            {
                                let _ = view.update(cx, |this, cx| this.clicked(cx));
                            }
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
        assert_eq!(play_action("Play", &[]), "Play", "nothing plays");
        assert_eq!(
            play_action("Pause", &["Google Chrome"]),
            "Pause — Google Chrome"
        );
        assert_eq!(
            play_action("Pause", &["Music", "Google Chrome", "Music"]),
            "Pause — Music, Google Chrome"
        );
        assert_eq!(play_action("Play / Pause", &[]), "Play / Pause");
        assert_eq!(
            tooltip(&play_action("Pause", &["Music"]), false),
            NEEDS_ACCESS,
            "without permission the names give way"
        );
    }

    fn guess(playing: bool, seen: bool, at: Instant) -> Option<Optimistic> {
        Some(Optimistic { playing, at, seen })
    }

    #[test]
    fn without_a_click_the_icon_follows_the_audio() {
        let now = Instant::now();
        assert_eq!(shows_pause(Some(true), None, now), Some(true));
        assert_eq!(shows_pause(Some(false), None, now), Some(false));
    }

    #[test]
    fn with_the_audio_feature_off_there_is_no_state_even_after_a_click() {
        let at = Instant::now();
        assert_eq!(shows_pause(None, None, at), None);
        assert_eq!(shows_pause(None, guess(true, false, at), at), None);
    }

    #[test]
    fn a_click_flips_the_icon_at_once() {
        let at = Instant::now();
        assert_eq!(
            shows_pause(Some(false), guess(true, false, at), at),
            Some(true),
            "click while nothing plays shows Pause"
        );
        assert_eq!(
            shows_pause(Some(true), guess(false, true, at), at),
            Some(false),
            "click while playing shows Play"
        );
    }

    #[test]
    fn the_guess_holds_just_under_five_seconds_and_not_at_five() {
        let at = Instant::now();
        let click = guess(false, true, at);
        let ms = Duration::from_millis(1);
        assert_eq!(
            shows_pause(Some(true), click, at + OPTIMISTIC_FOR - ms),
            Some(false)
        );
        assert_eq!(
            shows_pause(Some(true), click, at + OPTIMISTIC_FOR),
            Some(true)
        );
        assert_eq!(
            shows_pause(Some(true), click, at + OPTIMISTIC_FOR + ms),
            Some(true)
        );
    }

    #[test]
    fn a_change_of_the_audio_state_ends_the_guess_before_the_timeout() {
        let at = Instant::now();
        let soon = at + Duration::from_millis(300);
        assert_eq!(
            shows_pause(Some(false), guess(false, true, at), soon),
            Some(false),
            "pause confirmed"
        );
        assert_eq!(
            shows_pause(Some(true), guess(true, true, at), soon),
            Some(true),
            "a guess equal to the audio changes nothing"
        );
        assert_eq!(
            shows_pause(Some(false), guess(true, true, at), soon),
            Some(false),
            "the audio says otherwise: it wins"
        );
    }

    #[test]
    fn a_clock_before_the_click_keeps_the_guess() {
        let now = Instant::now();
        let at = now + Duration::from_secs(1);
        assert_eq!(
            shows_pause(Some(true), guess(false, true, at), now),
            Some(false)
        );
    }
}
