//! Media controls: play / pause, next and previous, sent like the keyboard's media keys to
//! the system's current player. Track details are not read. A feature (commands, CLI, MCP), one
//! quick-strip item of three buttons and a widget (`ui`); what plays is read from the
//! `toolcrab_ui::playback` source.

pub mod ui;

use std::rc::Rc;

use anyhow::{Result, bail};
use serde_json::{Value, json};
use toolcrab_core::{Command, CommandSpec, Effect, Feature, LogArgs};
use toolcrab_platform::{MediaKey, MediaKeyError};
use toolcrab_ui::feature::{FeatureUi, HasUi};

pub const ID: &str = "media";
pub const PLAY_PAUSE: &str = "media.play_pause";
pub const NEXT: &str = "media.next";
pub const PREVIOUS: &str = "media.previous";
pub const QUICK_ID: &str = "media";

const ACTS_ON: &str = "Acts on the system's current player, like the keyboard's media keys; \
                       returns no track information.";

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

    fn needs(&self) -> Option<toolcrab_platform::Capability> {
        Some(toolcrab_platform::Capability::MediaKeys)
    }

    /// Its own tests run it on any OS, with fakes.
    fn available(&self) -> bool {
        cfg!(test) || toolcrab_platform::capabilities().offers(self.needs())
    }

    fn name(&self) -> &'static str {
        "Media controls"
    }

    fn description(&self) -> &'static str {
        // The per-OS text of the UI's locale (`features.media.description`).
        if toolcrab_ui::i18n::words().texts == toolcrab_platform::os_words::MACOS.texts {
            "macOS does not let apps read track details. Toolcrab can send play / pause, next \
             and previous like the media keys."
        } else {
            "Toolcrab can send play / pause, next and previous like the media keys."
        }
    }

    fn start(&mut self) -> Result<()> {
        Ok(())
    }

    fn stop(&mut self) {}

    fn commands(&self) -> Vec<CommandSpec> {
        [
            (PLAY_PAUSE, "Play or pause media."),
            (NEXT, "Skip to the next media track."),
            (PREVIOUS, "Go back to the previous media track."),
        ]
        .into_iter()
        .map(|(name, what)| {
            CommandSpec::without_params(name, &format!("{what} {ACTS_ON}"), Effect::Changes)
                .logs(LogArgs::All)
        })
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

impl HasUi for MediaFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(ui::contract::MediaUi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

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
        let hint = toolcrab_platform::os_words().media_keys_hint;
        assert!(format!("{error}").contains(hint), "{error}");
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
    fn its_ui_is_the_media_feature() {
        let (feature, _) = feature(Ok(()));
        assert_eq!(feature.ui().id(), ID);
    }
}
