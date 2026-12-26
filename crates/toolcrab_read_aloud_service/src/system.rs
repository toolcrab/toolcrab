//! The real parts of Read aloud: the system's output, clipboard and selection, the app's folders
//! and the helper beside the app.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use toolcrab_core::duck::Ducking;
use toolcrab_engine_kit::{Budget, Keep, WallClock};
use toolcrab_fetch::UreqHttp;
use toolcrab_fetch::set::HttpFetch;
use toolcrab_platform::{
    Capability, Pasteboard, PasteboardContent, PasteboardRead, Selected, SelectionEnd,
};
use toolcrab_speech::arbiter::Arbiter;
use toolcrab_speech::cue::{Cue, play_cue};
use toolcrab_speech::playback::Output;
use toolcrab_speech::playback_cpal::CpalOutput;
use toolcrab_tts::models::ModelSet;
use toolcrab_tts::{ProcessEngine, Tier};

use crate::{
    Deps, Found, Hooks, MAX_READ_CHARS, Model, PAUSE_LIMIT, ReadError, Sounds, Sources, Tell, lock,
    start,
};

/// How long a clipboard read may wait for the app that holds it (X11).
const CLIPBOARD_WAIT: Duration = Duration::from_secs(2);
/// The folder of the voice model's files in the app's `models` folder.
const VOICE_DIR: &str = "voice";

/// The quality tier of this computer: its GPU for the models and its memory; `None`: not
/// offered here.
pub fn this_tier() -> Option<Tier> {
    let gpu = toolcrab_platform::capabilities().offers(Some(Capability::ModelGpu));
    toolcrab_tts::tier(gpu, toolcrab_platform::machine_facts().memory)
}

/// The default output device. A cue opens it on a thread of its own, as the open may take a
/// moment and a cue may be asked for on the main thread. A notice goes to `Tell`.
struct SystemSounds(Arbiter, Tell);

impl Sounds for SystemSounds {
    fn notice(&self, error: &ReadError) {
        (self.1)(error.clone());
    }

    fn output(&self) -> Result<Box<dyn Output>, String> {
        CpalOutput::open()
            .map(|output| Box::new(output) as Box<dyn Output>)
            .map_err(|error| error.to_string())
    }

    fn cue(&self, cue: Cue) {
        let arbiter = self.0.clone();
        let spawned = std::thread::Builder::new()
            .name("toolcrab-read-aloud-cue".into())
            .spawn(move || {
                let played = CpalOutput::open()
                    .map_err(|error| error.to_string())
                    .and_then(|output| {
                        play_cue(&arbiter, Box::new(output), cue)
                            .map(drop)
                            .map_err(|refused| format!("{refused:?}"))
                    });
                if let Err(why) = played {
                    log::info!("read aloud: the {cue:?} cue did not play: {why}");
                }
            });
        if let Err(error) = spawned {
            log::warn!("read aloud: no thread for the {cue:?} cue: {error}");
        }
    }
}

/// The system's clipboard, opened at the first read, and its selections.
#[derive(Default)]
struct SystemSources {
    pasteboard: Mutex<Option<Box<dyn Pasteboard>>>,
}

impl Sources for SystemSources {
    fn clipboard(&self) -> Result<Found, String> {
        let mut slot = lock(&self.pasteboard);
        let pasteboard = match slot.take() {
            Some(pasteboard) => pasteboard,
            None => toolcrab_platform::system_pasteboard().map_err(|e| format!("{e:#}"))?,
        };
        let read = pasteboard.read_within(CLIPBOARD_WAIT);
        *slot = Some(pasteboard);
        Ok(match read.map_err(|e| format!("{e:#}"))? {
            PasteboardRead::Content {
                content: PasteboardContent::Text(text),
                ..
            } => Found::Text(text, Vec::new()),
            _ => Found::Nothing,
        })
    }

    fn selection(&self) -> Result<Found, String> {
        let source = toolcrab_platform::system_selection().map_err(|e| format!("{e:#}"))?;
        let read = source
            .read(SelectionEnd::default())
            .map_err(|e| format!("{e:#}"))?;
        Ok(match read {
            Some(Selected::Text(read)) => Found::Text(read.text, read.blocks),
            Some(Selected::CanCopy(_)) => Found::CopyOnly,
            None => Found::Nothing,
        })
    }
}

/// Starts the real service: the set of this computer's tier in the app's `models` folder, the
/// helper beside the app, the model counted in `budget`.
pub fn start_system(
    budget: Arc<Budget>,
    arbiter: Arbiter,
    ducking: Ducking,
    keep: Keep,
    hooks: Hooks,
) -> io::Result<Arc<dyn Model>> {
    let tier = this_tier()
        .ok_or_else(|| io::Error::other("Read aloud is not offered on this computer"))?;
    let models = toolcrab_platform::app_dirs()
        .map_err(io::Error::other)?
        .data
        .join("models");
    let deps = Deps {
        dir: models.join(VOICE_DIR),
        set: ModelSet::of(tier.quant),
        fetch: Arc::new(HttpFetch(UreqHttp::new())),
        engine: Box::new(move || {
            toolcrab_platform::keep_out_of_backups(&models);
            toolcrab_tts::helper_path().map(ProcessEngine::new)
        }),
        clock: Arc::new(WallClock),
        budget: Some(budget),
        steps: tier.steps,
        max_chars: MAX_READ_CHARS,
        sounds: Arc::new(SystemSounds(arbiter.clone(), hooks.tell)),
        arbiter,
        sources: Arc::new(SystemSources::default()),
        pause_limit: PAUSE_LIMIT,
        moved: hooks.moved,
        ducking,
    };
    Ok(start(deps, keep, hooks.publish)?)
}
