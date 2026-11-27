//! The Vad and Recognizer implementations over whisper.cpp.

use std::borrow::Cow;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
    WhisperVadContext, WhisperVadContextParams, WhisperVadParams,
};

use crate::engine::{Recognizer, Result, Vad};
use crate::language::{Detection, pick};
use crate::{LangCode, SAMPLE_RATE, Span};

/// Silero: silence that ends a speech span, in ms.
pub const VAD_MIN_SILENCE_MS: i32 = 500;
/// Silero: a longer speech span is split, in seconds.
pub const VAD_MAX_SPEECH_SECS: f32 = 30.0;
/// Silero: audio kept on each side of a speech span, in ms.
pub const VAD_PAD_MS: i32 = 100;
/// Shorter audio is padded with silence before decoding: whisper.cpp returns nothing under 1 s.
pub const MIN_DECODE: usize = (SAMPLE_RATE + SAMPLE_RATE / 10) as usize;

/// Silero VAD run through whisper.cpp.
pub struct WhisperVad {
    ctx: WhisperVadContext,
}

impl WhisperVad {
    /// Loads the Silero model at `model` (`ggml-silero-*.bin`).
    pub fn new(model: &Path) -> Result<Self> {
        let path = model.to_str().ok_or("model path is not UTF-8")?;
        Ok(Self {
            ctx: WhisperVadContext::new(path, WhisperVadContextParams::new())?,
        })
    }
}

impl Vad for WhisperVad {
    fn speech(&mut self, audio: &[f32]) -> Result<Vec<Span>> {
        let mut params = WhisperVadParams::new();
        params.set_min_silence_duration(VAD_MIN_SILENCE_MS);
        params.set_max_speech_duration(VAD_MAX_SPEECH_SECS);
        params.set_speech_pad(VAD_PAD_MS);
        self.ctx.detect_speech(audio)?;
        let len = u32::try_from(audio.len()).unwrap_or(u32::MAX);
        let samples = |centis: f32| ((centis * (SAMPLE_RATE / 100) as f32) as u32).min(len);
        Ok(self
            .ctx
            .segments_from_probabilities(params)?
            .map(|s| Span {
                start: samples(s.start),
                end: samples(s.end),
            })
            .filter(|s| s.start < s.end)
            .collect())
    }
}

/// A Whisper model with one state for language detection and decoding.
pub struct Whisper {
    /// The patched whisper.cpp skips an encode of the input this state encoded last, so a decode
    /// right after the detection of the same audio runs the encoder once. Decodes keep the
    /// default audio context: `full()` leaves it in the state for the next detection.
    state: WhisperState,
    threads: usize,
    /// Passed to every decode as the initial prompt: a glossary of terms raises their accuracy.
    pub prompt: Option<String>,
}

impl Whisper {
    /// Loads the ggml model at `model`, on the GPU when the build has one.
    pub fn new(model: &Path) -> Result<Self> {
        let mut params = WhisperContextParameters::default();
        params.flash_attn(true);
        let ctx = WhisperContext::new_with_params(model, params)?;
        Ok(Self {
            state: ctx.create_state()?,
            threads: std::thread::available_parallelism().map_or(1, |n| n.get()),
            prompt: None,
        })
    }
}

impl Recognizer for Whisper {
    fn detect(&mut self, audio: &[f32], among: &[LangCode]) -> Result<Option<Detection>> {
        let ids = among
            .iter()
            .map(|l| Ok((l.clone(), lang_id(l)?)))
            .collect::<Result<Vec<_>>>()?;
        if ids.is_empty() {
            return Ok(None);
        }
        // The decode's padding, so that both build the same encoder input.
        self.state.pcm_to_mel(&padded(audio), self.threads)?;
        let (_, probabilities) = self.state.lang_detect(0, self.threads)?;
        Ok(pick(&probabilities, &ids))
    }

    fn decode(&mut self, audio: &[f32], lang: LangCode, abort: &AtomicBool) -> Result<Vec<String>> {
        lang_id(&lang)?;
        if abort.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some(&lang.0));
        params.set_no_context(true);
        params.set_n_threads(i32::try_from(self.threads).unwrap_or(i32::MAX));
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        if let Some(prompt) = &self.prompt {
            if prompt.contains('\0') {
                return Err("prompt contains a NUL byte".into());
            }
            params.set_initial_prompt(prompt);
        }
        // SAFETY: `full` consumes `params` and returns before `abort`'s borrow ends, so the
        // callback never reads a dangling pointer; it only loads the atomic.
        unsafe {
            params.set_abort_callback(Some(aborted));
            params.set_abort_callback_user_data(abort as *const AtomicBool as *mut c_void);
        }
        if let Err(e) = self.state.full(params, &padded(audio)) {
            return if abort.load(Ordering::Relaxed) {
                Ok(Vec::new())
            } else {
                Err(e.into())
            };
        }
        self.state
            .as_iter()
            .map(|s| Ok(s.to_str_lossy()?.into_owned()))
            .collect()
    }
}

unsafe extern "C" fn aborted(data: *mut c_void) -> bool {
    // SAFETY: `data` is the `&AtomicBool` set in `decode`, alive for the whole `full` call.
    unsafe { &*(data as *const AtomicBool) }.load(Ordering::Relaxed)
}

pub(crate) fn lang_id(lang: &LangCode) -> Result<usize> {
    let id =
        whisper_rs::get_lang_id(&lang.0).ok_or_else(|| format!("unknown language {:?}", lang.0))?;
    Ok(usize::try_from(id)?)
}

/// `audio`, padded with silence to `MIN_DECODE` when shorter.
fn padded(audio: &[f32]) -> Cow<'_, [f32]> {
    if audio.len() >= MIN_DECODE {
        return Cow::Borrowed(audio);
    }
    let mut out = audio.to_vec();
    out.resize(MIN_DECODE, 0.0);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_audio_is_padded_to_the_minimum() {
        let short = vec![0.5; MIN_DECODE - 1];
        let got = padded(&short);
        assert_eq!(got.len(), MIN_DECODE);
        assert_eq!(got[MIN_DECODE - 2], 0.5);
        assert_eq!(got[MIN_DECODE - 1], 0.0);
        assert_eq!(padded(&[]).len(), MIN_DECODE);
    }

    #[test]
    fn audio_at_or_over_the_minimum_is_untouched() {
        let exact = vec![0.5; MIN_DECODE];
        assert!(matches!(padded(&exact), Cow::Borrowed(a) if a.len() == MIN_DECODE));
        let long = vec![0.5; MIN_DECODE + 1];
        assert!(matches!(padded(&long), Cow::Borrowed(a) if a.len() == MIN_DECODE + 1));
    }

    #[test]
    fn language_codes_map_to_whisper_ids() {
        assert_eq!(lang_id(&LangCode("en".into())).unwrap(), 0);
        assert!(lang_id(&LangCode("uk".into())).is_ok());
        assert!(lang_id(&LangCode("xx".into())).is_err());
        assert!(lang_id(&LangCode("auto".into())).is_err());
    }
}
