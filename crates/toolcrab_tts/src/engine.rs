//! The engine interface speech runs on: the unit to speak, load options, limits and errors.
//! The limits mirror the helper's "Limits" (its crate docs): a unit outside them fails here
//! without a round trip.
//!
//! Decision record: `docs/adr/0102-tts-helper-process.md`.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Sample rate of the PCM an engine delivers, in Hz (s16, mono).
pub const SAMPLE_RATE: u32 = 24_000;

/// Most characters (Unicode scalar values) in a unit's text.
pub const MAX_TEXT_CHARS: usize = 500;
/// Longest [`Unit::duration`], in seconds.
pub const MAX_DURATION_SECS: f64 = 30.0;
/// Fewest sampling steps.
pub const MIN_STEPS: u32 = 1;
/// Most sampling steps.
pub const MAX_STEPS: u32 = 64;
/// Largest sampling-schedule `t_shift`; the smallest is just above zero.
pub const MAX_T_SHIFT: f32 = 1.0;
/// The engine's default sampling steps.
pub const DEFAULT_STEPS: u32 = 32;
/// The engine's default seed.
pub const DEFAULT_SEED: u64 = 42;
/// Codec frames per second: a given [`Unit::duration`] is rounded down to whole 40 ms frames.
pub const FRAME_RATE: u32 = 25;

/// A reference voice: a pre-encoded `.rvq` file and the transcript of its audio.
#[derive(Debug, Clone, PartialEq)]
pub struct Voice {
    pub path: PathBuf,
    pub text: String,
}

/// One unit to speak in one engine pass (about two sentences, already cleaned).
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    /// Not blank, no NUL, at most [`MAX_TEXT_CHARS`] characters.
    pub text: String,
    pub voice: Voice,
    /// The caller's time budget in seconds, in (0, [`MAX_DURATION_SECS`]]; the audio is this long
    /// rounded down to whole codec frames ([`duration_samples`]). `None`: the engine estimates it.
    pub duration: Option<f64>,
    /// Sampling steps, [`MIN_STEPS`]..=[`MAX_STEPS`].
    pub steps: u32,
    pub seed: u64,
}

impl Unit {
    /// `text` in `voice` with the engine's default steps and seed and no time budget.
    pub fn new(text: impl Into<String>, voice: Voice) -> Self {
        Self {
            text: text.into(),
            voice,
            duration: None,
            steps: DEFAULT_STEPS,
            seed: DEFAULT_SEED,
        }
    }

    /// [`Error::BadRequest`] unless the unit is within the limits.
    pub fn check(&self) -> Result<()> {
        if self.text.trim().is_empty() {
            return Err(Error::BadRequest("empty text".into()));
        }
        if self.text.contains('\0') {
            return Err(Error::BadRequest("NUL in text".into()));
        }
        let chars = self.text.chars().count();
        if chars > MAX_TEXT_CHARS {
            return Err(Error::BadRequest(format!(
                "text of {chars} characters, at most {MAX_TEXT_CHARS}"
            )));
        }
        if let Some(d) = self.duration
            && !(d.is_finite() && d > 0.0 && d <= MAX_DURATION_SECS)
        {
            return Err(Error::BadRequest(format!(
                "duration {d}, not in (0, {MAX_DURATION_SECS}]"
            )));
        }
        if !(MIN_STEPS..=MAX_STEPS).contains(&self.steps) {
            return Err(Error::BadRequest(format!(
                "steps {}, not in {MIN_STEPS}..={MAX_STEPS}",
                self.steps
            )));
        }
        Ok(())
    }
}

/// Samples of the audio for a `duration` in seconds, as the helper makes it: whole codec frames,
/// rounded down, at least one. Saturates at `usize::MAX` for a duration far outside the limits.
pub fn duration_samples(duration: f64) -> usize {
    let frames = ((duration * f64::from(FRAME_RATE) + 1e-6).floor() as usize).max(1);
    frames.saturating_mul((SAMPLE_RATE / FRAME_RATE) as usize)
}

/// How the engine loads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadOptions {
    /// CPU threads; `None`: the engine's default (half of the logical cores).
    pub threads: Option<u32>,
}

/// Why there is no sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No helper program at this path.
    HelperMissing(PathBuf),
    /// The engine could not load the model; the message says what went wrong (end of the stream,
    /// exit status, timeout) and ends with the engine's last log line when there is one.
    LoadFailed(String),
    /// The loaded engine is gone (it died or was stopped); load again.
    NotLoaded,
    /// The engine died during this call; load again.
    HelperDied(String),
    /// The engine died, or was stopped as hung, while it finished a unit given up on a cancel,
    /// before this unit was sent: nothing of this unit was spoken; load again and speak it.
    GivenUpDied(String),
    /// The unit was refused or failed (limits, missing voice file, failed synthesis); the engine
    /// stays usable.
    BadRequest(String),
    /// The cancel flag was set; a loaded model stays loaded.
    Cancelled,
    /// The engine did not start: the system refused the helper or a thread. `kind` is the system's
    /// own, `reason` its text with what was tried.
    Io { kind: io::ErrorKind, reason: String },
    /// The shared memory budget refused the load: other models in use take the room.
    NoRoom(toolcrab_engine_kit::NoRoom),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HelperMissing(path) => write!(f, "no speech helper at {}", path.display()),
            Self::LoadFailed(why) => write!(f, "cannot load the speech model: {why}"),
            Self::NotLoaded => f.write_str("the speech engine is not loaded"),
            Self::HelperDied(why) | Self::GivenUpDied(why) => {
                write!(f, "the speech engine stopped: {why}")
            }
            Self::BadRequest(why) => write!(f, "cannot speak this text: {why}"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Io { reason, .. } => write!(f, "speech engine I/O: {reason}"),
            Self::NoRoom(why) => write!(f, "cannot load the speech model: {why}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Loads a speech model and speaks units.
pub trait Engine: Send + Sync {
    /// A loaded model; dropping it unloads the model.
    type Loaded: Send + Sync;

    /// Loads the language model `model` with the audio codec `codec`.
    fn load(&self, model: &Path, codec: &Path, options: &LoadOptions) -> Result<Self::Loaded>;

    /// Speaks `unit`. Calls `on_audio` with each piece of PCM ([`SAMPLE_RATE`], mono) as it
    /// arrives; returns the total samples. Returns [`Error::Cancelled`] soon after `cancel` is
    /// set, with no `on_audio` call after the cancel is seen; the model stays loaded and no sound
    /// of the cancelled unit reaches a later one. After [`Error::HelperDied`],
    /// [`Error::GivenUpDied`] or [`Error::NotLoaded`] the model is gone: [`Engine::is_alive`] is
    /// false and the caller loads again.
    fn speak(
        &self,
        model: &Self::Loaded,
        unit: &Unit,
        on_audio: &mut dyn FnMut(&[i16]),
        cancel: &AtomicBool,
    ) -> Result<usize>;

    /// [`Engine::speak`], calling `on_start` once when the engine begins this unit: after the
    /// rest of a given-up one, before its sound.
    fn speak_with_start(
        &self,
        model: &Self::Loaded,
        unit: &Unit,
        on_start: &mut dyn FnMut(),
        on_audio: &mut dyn FnMut(&[i16]),
        cancel: &AtomicBool,
    ) -> Result<usize> {
        on_start();
        self.speak(model, unit, on_audio, cancel)
    }

    /// False once the loaded model is gone; the next [`Engine::speak`] fails
    /// ([`Error::HelperDied`] or [`Error::NotLoaded`]) and the caller loads again.
    fn is_alive(&self, model: &Self::Loaded) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit() -> Unit {
        Unit::new(
            "a",
            Voice {
                path: "v.rvq".into(),
                text: String::new(),
            },
        )
    }

    #[test]
    fn text_limit_edges() {
        let with = |text: String| Unit { text, ..unit() }.check();
        assert!(with(String::new()).is_err());
        assert!(with(" \n".into()).is_err());
        assert!(with("ї".repeat(MAX_TEXT_CHARS)).is_ok());
        for nul in ["\0", "a\0", "\0a", "a\0b"] {
            assert!(
                matches!(with(nul.into()), Err(Error::BadRequest(_))),
                "{nul:?}"
            );
        }
        assert!(matches!(
            with("ї".repeat(MAX_TEXT_CHARS + 1)),
            Err(Error::BadRequest(_))
        ));
    }

    #[test]
    fn duration_limit_edges() {
        let with = |d: f64| {
            Unit {
                duration: Some(d),
                ..unit()
            }
            .check()
        };
        for ok in [1e-9, 0.04, MAX_DURATION_SECS] {
            assert!(with(ok).is_ok(), "{ok}");
        }
        for bad in [
            0.0,
            -0.0,
            -1.0,
            MAX_DURATION_SECS + 1e-9,
            f64::NAN,
            f64::INFINITY,
        ] {
            assert!(with(bad).is_err(), "{bad}");
        }
        assert!(unit().check().is_ok());
    }

    #[test]
    fn steps_limit_edges() {
        for (steps, ok) in [
            (0, false),
            (MIN_STEPS, true),
            (MAX_STEPS, true),
            (MAX_STEPS + 1, false),
        ] {
            assert_eq!(Unit { steps, ..unit() }.check().is_ok(), ok, "{steps}");
        }
    }

    #[test]
    fn duration_rounds_down_to_whole_frames() {
        assert_eq!(duration_samples(3.0), 72_000);
        assert_eq!(duration_samples(2.12), 53 * 960);
        assert_eq!(duration_samples(0.01), 960);
        assert_eq!(duration_samples(0.079), 960);
        assert_eq!(duration_samples(0.08), 2 * 960);
        assert_eq!(duration_samples(f64::INFINITY), usize::MAX);
        assert_eq!(duration_samples(1e300), usize::MAX);
        assert_eq!(duration_samples(f64::NAN), 960);
    }
}
