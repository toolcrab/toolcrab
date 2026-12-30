//! The real parts of Read aloud: the system's output, clipboard and selection, the app's folders
//! and the helper beside the app.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use toolcrab_core::duck::Ducking;
use toolcrab_core::fault::Fault;
use toolcrab_engine_kit::{Budget, Keep, WallClock};
use toolcrab_fetch::UreqHttp;
use toolcrab_fetch::set::HttpFetch;
use toolcrab_platform::{
    Capability, Pasteboard, PasteboardContent, PasteboardRead, Selected, SelectionEnd,
};
use toolcrab_speech::arbiter::Arbiter;
use toolcrab_speech::cue::{Cue, play_cue};
use toolcrab_speech::playback::Output;
use toolcrab_speech::playback_cpal::{CpalOutput, OutputError};
use toolcrab_tts::models::ModelSet;
use toolcrab_tts::{ProcessEngine, Tier};

use crate::{
    Deps, Failure, Found, Hooks, MAX_READ_CHARS, Model, PAUSE_LIMIT, ReadError, Sounds, Sources,
    Tell, lock, start,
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

/// The default output device. A cue opens it on a thread of its own, as the open may take a moment
/// and a cue may be asked for on the main thread. A notice goes to [`Tell`].
struct SystemSounds(Arbiter, Tell);

impl Sounds for SystemSounds {
    fn notice(&self, error: &ReadError) {
        (self.1)(error.clone());
    }

    fn output(&self) -> Result<Box<dyn Output>, Failure> {
        CpalOutput::open()
            .map(|output| Box::new(output) as Box<dyn Output>)
            .map_err(output_failure)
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

fn output_failure(error: OutputError) -> Failure {
    match error {
        OutputError::NoDevice => Failure::NoOutput,
        OutputError::Device(_) => Failure::Output(Fault::other(error.to_string())),
    }
}

/// The system's clipboard, opened at the first read, and its selections.
#[derive(Default)]
struct SystemSources {
    pasteboard: Mutex<Option<Box<dyn Pasteboard>>>,
}

impl Sources for SystemSources {
    fn clipboard(&self) -> Result<Found, Failure> {
        let mut slot = lock(&self.pasteboard);
        let pasteboard = match slot.take() {
            Some(pasteboard) => pasteboard,
            None => toolcrab_platform::system_pasteboard()
                .map_err(|error| Failure::Clipboard(Fault::of(&error)))?,
        };
        let read = pasteboard.read_within(CLIPBOARD_WAIT);
        *slot = Some(pasteboard);
        Ok(
            match read.map_err(|error| Failure::Clipboard(Fault::of(&error)))? {
                PasteboardRead::Content {
                    content: PasteboardContent::Text(text),
                    ..
                } => Found::Text(text, Vec::new()),
                _ => Found::Nothing,
            },
        )
    }

    fn selection(&self) -> Result<Found, Failure> {
        if toolcrab_platform::selection_needs_accessibility()
            && !toolcrab_platform::accessibility_granted()
        {
            return Err(Failure::NeedsAccessibility);
        }
        let read = toolcrab_platform::system_selection()
            .and_then(|source| source.read(SelectionEnd::default()))
            .map_err(|error| Failure::Selection(Fault::of(&error)))?;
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

#[cfg(test)]
mod tests {
    use toolcrab_engine_kit::NoRoom;
    use toolcrab_platform::RichText;
    use toolcrab_platform::keeper::Board;
    use toolcrab_tts::tier::GPU_STEPS;

    use super::*;

    #[test]
    fn it_is_offered_on_apple_silicon_only_with_the_steps_of_a_gpu() {
        let apple_silicon = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        assert_eq!(
            this_tier().map(|tier| tier.steps),
            apple_silicon.then_some(GPU_STEPS)
        );
    }

    #[test]
    fn each_notice_reaches_the_teller_as_it_is_in_order() {
        let told = Arc::<Mutex<Vec<ReadError>>>::default();
        let heard = told.clone();
        let tell: Tell = Arc::new(move |error| lock(&heard).push(error));
        let sounds = SystemSounds(Arbiter::default(), tell);
        assert!(lock(&told).is_empty(), "nothing before a notice");
        let room = NoRoom { needs: 2, busy: 1 };
        let errors = [
            ReadError::EmptyClipboard,
            ReadError::NoRoom(room),
            ReadError::Failed(Failure::NoOutput),
        ];
        for error in &errors {
            sounds.notice(error);
        }
        assert_eq!(*lock(&told), errors);
    }

    #[test]
    fn a_missing_output_and_one_that_does_not_open_are_told_apart() {
        assert_eq!(output_failure(OutputError::NoDevice), Failure::NoOutput);
        assert_eq!(
            Failure::NoOutput.detail(),
            OutputError::NoDevice.to_string()
        );
        assert_eq!(
            output_failure(OutputError::Device("no config".into())),
            Failure::Output(Fault::other("audio output: no config"))
        );
    }

    /// Sources over a clipboard that answers `read`; the system's own is never opened.
    fn over(read: Result<PasteboardRead, String>) -> SystemSources {
        let board = Board::default();
        *lock(&board.now) = Some(read);
        SystemSources {
            pasteboard: Mutex::new(Some(Box::new(board))),
        }
    }

    fn copied(content: PasteboardContent) -> PasteboardRead {
        PasteboardRead::Content {
            content,
            source_app: None,
            rich: RichText::default(),
        }
    }

    #[test]
    fn only_a_text_on_the_clipboard_is_found() {
        let text = |text: &str| copied(PasteboardContent::Text(text.into()));
        let found = |text: &str| Found::Text(text.into(), Vec::new());
        let cases = [
            (text(" Two\nlines. "), found(" Two\nlines. ")),
            (text(""), found("")),
            (copied(PasteboardContent::Image(vec![1, 2])), Found::Nothing),
            (
                copied(PasteboardContent::Files(vec!["/a/b.txt".into()])),
                Found::Nothing,
            ),
            (PasteboardRead::Empty, Found::Nothing),
            (PasteboardRead::Concealed, Found::Nothing),
            (PasteboardRead::Transient, Found::Nothing),
        ];
        for (read, want) in cases {
            let case = format!("{read:?}");
            assert_eq!(over(Ok(read)).clipboard(), Ok(want), "{case}");
        }
    }

    #[test]
    fn a_clipboard_that_failed_says_why_and_stays_open_for_the_next_read() {
        let sources = over(Err("the owner is gone".into()));
        for _ in 0..2 {
            assert_eq!(
                sources.clipboard(),
                Err(Failure::Clipboard(Fault::other("the owner is gone")))
            );
            assert!(lock(&sources.pasteboard).is_some(), "kept open");
        }
    }
}
