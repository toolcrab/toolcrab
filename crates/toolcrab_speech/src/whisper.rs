//! The Vad and Recognizer implementations over whisper.cpp.

use std::borrow::Cow;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
    WhisperVadContext, WhisperVadContextParams, WhisperVadParams,
};

use crate::engine::{Recognizer, Result, Segment, Vad};
use crate::language::{Detected, pick};
use crate::languages::LANGUAGES;
use crate::{LangCode, SAMPLE_RATE, Span};

/// The build decodes on the GPU (Metal); elsewhere whisper.cpp runs on the CPU alone.
const GPU: bool = cfg!(target_os = "macos");

/// `threads_of` this machine's logical cores.
fn threads() -> usize {
    let cores = std::thread::available_parallelism().ok().map(usize::from);
    threads_of(cores, GPU)
}

/// Every one of `cores` (1 when unknown) with a `gpu` doing the heavy part; `cpu_threads` of
/// them (taken as 4 when unknown) without one.
fn threads_of(cores: Option<usize>, gpu: bool) -> usize {
    if gpu {
        cores.unwrap_or(1)
    } else {
        toolcrab_engine_kit::cpu_threads(cores.unwrap_or(4))
    }
}

/// Silero: silence that ends a speech span, in ms.
pub const VAD_MIN_SILENCE_MS: i32 = 500;
/// Silero: a shorter run of speech is no span, in ms; it counts in frames of 32 ms, so 80 keeps
/// 3 frames (96 ms) and up. Lone words of a live check had 4–5 frames and were lost at the
/// default 250; a 2-frame bump of distant mumble is the first noise it would take.
pub const VAD_MIN_SPEECH_MS: i32 = 80;
/// Silero: a longer speech span is split, in seconds.
pub const VAD_MAX_SPEECH_SECS: f32 = 30.0;
/// Silero: audio kept on each side of a speech span, in ms.
pub const VAD_PAD_MS: i32 = 100;
/// Shorter audio is padded with silence before decoding: whisper.cpp returns nothing under 1 s.
pub const MIN_DECODE: usize = (SAMPLE_RATE + SAMPLE_RATE / 10) as usize;
/// The encoder positions of one second of audio, and of the full 30 s window.
const CTX_PER_SECOND: usize = 50;
const FULL_CTX: usize = 1500;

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
        params.set_min_speech_duration(VAD_MIN_SPEECH_MS);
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
    /// The state holds a preview's shorter audio context.
    narrowed: bool,
    threads: usize,
    /// Tokens from this id on are special (timestamps, language, task), not text.
    eot: whisper_rs::WhisperTokenId,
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
            eot: ctx.token_eot(),
            state: ctx.create_state()?,
            narrowed: false,
            threads: threads(),
            prompt: None,
        })
    }
}

impl Recognizer for Whisper {
    fn detect(&mut self, audio: &[f32], among: &[LangCode]) -> Result<Detected> {
        let ids = among
            .iter()
            .map(|l| Ok((l.clone(), lang_id(l)?)))
            .collect::<Result<Vec<_>>>()?;
        if ids.is_empty() {
            return Ok(Detected::default());
        }
        let offered = LANGUAGES
            .iter()
            .map(|l| {
                let l = LangCode(l.code.into());
                lang_id(&l).map(|id| (l, id))
            })
            .collect::<Result<Vec<_>>>()?;
        // The decode's padding, so that both build the same encoder input.
        let audio = padded(audio);
        if self.narrowed {
            self.set_audio_ctx(&audio, 0)?;
        }
        self.state.pcm_to_mel(&audio, self.threads)?;
        let (_, probabilities) = self.state.lang_detect(0, self.threads)?;
        Ok(Detected {
            among: pick(&probabilities, &ids),
            any: pick(&probabilities, &offered),
        })
    }

    fn decode(
        &mut self,
        audio: &[f32],
        lang: LangCode,
        abort: &AtomicBool,
    ) -> Result<Vec<Segment>> {
        self.full(&padded(audio), &lang, abort, 0)
    }

    /// Encodes only the audio context `audio` needs (`preview_ctx`) instead of the whole 30 s
    /// window: several times faster, so that it also ends soon after `abort`. Its detection
    /// runs on that context too, and the decode reuses its encoder pass.
    fn preview(
        &mut self,
        audio: &[f32],
        lang: Option<LangCode>,
        among: &[LangCode],
        otherwise: LangCode,
        abort: &AtomicBool,
    ) -> Result<Vec<Segment>> {
        let audio = padded(audio);
        let n_ctx = preview_ctx(audio.len());
        self.set_audio_ctx(&audio, n_ctx)?;
        let lang = match lang {
            Some(lang) => lang,
            None => {
                let ids = among
                    .iter()
                    .map(|l| Ok((l.clone(), lang_id(l)?)))
                    .collect::<Result<Vec<_>>>()?;
                let (_, probabilities) = self.state.lang_detect(0, self.threads)?;
                pick(&probabilities, &ids).map_or(otherwise, |d| d.lang)
            }
        };
        self.full(&audio, &lang, abort, n_ctx)
    }
}

impl Whisper {
    /// Leaves `n_ctx` (0: the default) as the state's audio context, which a detection uses, and
    /// the mel of `audio` in the state, without encoding.
    fn set_audio_ctx(&mut self, audio: &[f32], n_ctx: usize) -> Result<()> {
        // Any language: a missing one would be detected, which encodes.
        let lang = LangCode("en".into());
        let mut params = self.params(&lang, n_ctx);
        // SAFETY: the callback reads nothing.
        unsafe { params.set_start_encoder_callback(Some(no_encode)) };
        self.state.full(params, audio)?;
        self.narrowed = n_ctx != 0;
        Ok(())
    }

    fn params<'a>(&self, lang: &'a LangCode, n_ctx: usize) -> FullParams<'a, 'a> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some(&lang.0));
        params.set_no_context(true);
        params.set_n_threads(i32::try_from(self.threads).unwrap_or(i32::MAX));
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_audio_ctx(i32::try_from(n_ctx).unwrap_or(0));
        params
    }

    /// `n_ctx` other than 0 is a preview: no temperature fallback either, so that a draft costs
    /// one decoding pass at most.
    fn full(
        &mut self,
        audio: &[f32],
        lang: &LangCode,
        abort: &AtomicBool,
        n_ctx: usize,
    ) -> Result<Vec<Segment>> {
        lang_id(lang)?;
        if abort.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        let mut params = self.params(lang, n_ctx);
        if n_ctx != 0 {
            params.set_temperature_inc(0.0);
            // A short context makes the decoder loop on a phrase now and then: bounded by the
            // tokens the audio can hold.
            params.set_single_segment(true);
            params.set_max_tokens(preview_tokens(audio.len()));
            // Quotes, dashes and brackets are what a draft of noise loops on.
            params.set_suppress_nst(true);
        }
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
        let done = self.state.full(params, audio);
        self.narrowed = n_ctx != 0;
        if let Err(e) = done {
            return if abort.load(Ordering::Relaxed) {
                Ok(Vec::new())
            } else {
                Err(e.into())
            };
        }
        let len = u32::try_from(audio.len()).unwrap_or(u32::MAX);
        let at = |centis: i64| {
            u32::try_from(centis.max(0) * i64::from(SAMPLE_RATE / 100))
                .unwrap_or(u32::MAX)
                .min(len)
        };
        self.state
            .as_iter()
            .map(|s| {
                let p: Vec<f32> = (0..s.n_tokens())
                    .filter_map(|i| s.get_token(i))
                    .filter(|t| t.token_id() < self.eot)
                    .map(|t| t.token_probability())
                    .collect();
                Ok(Segment {
                    text: s.to_str_lossy()?.into_owned(),
                    span: Span {
                        start: at(s.start_timestamp()),
                        end: at(s.end_timestamp()),
                    },
                    p_min: p.iter().copied().fold(1.0, f32::min),
                    p_mean: if p.is_empty() {
                        1.0
                    } else {
                        p.iter().sum::<f32>() / p.len() as f32
                    },
                })
            })
            .collect()
    }
}

unsafe extern "C" fn no_encode(
    _: *mut whisper_rs::WhisperSysContext,
    _: *mut whisper_rs::WhisperSysState,
    _: *mut c_void,
) -> bool {
    false
}

/// The audio context a preview of `samples` encodes: its length and 1 s of the silence after
/// it, in steps of 64 positions, at most the full window.
fn preview_ctx(samples: usize) -> usize {
    let seconds = samples.div_ceil(SAMPLE_RATE as usize) + 1;
    (seconds * CTX_PER_SECOND)
        .next_multiple_of(64)
        .min(FULL_CTX)
}

/// The most tokens a preview of `samples` decodes: more than fast speech needs, 12 a second.
fn preview_tokens(samples: usize) -> i32 {
    let seconds = samples.div_ceil(SAMPLE_RATE as usize);
    i32::try_from(seconds * 12 + 16).unwrap_or(i32::MAX)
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
    fn whisper_takes_every_core_only_with_a_gpu() {
        for (cores, gpu, want) in [
            (Some(1), true, 1),
            (Some(10), true, 10),
            (Some(32), true, 32),
            (None, true, 1),
            (Some(1), false, 1),
            (Some(3), false, 2),
            (Some(10), false, 5),
            (Some(16), false, 8),
            (Some(32), false, 8),
            (None, false, 2),
        ] {
            assert_eq!(threads_of(cores, gpu), want, "{cores:?} cores, GPU {gpu}");
        }
    }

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
    fn a_preview_encodes_its_audio_and_a_second_of_silence_in_steps_of_64() {
        let s = SAMPLE_RATE as usize;
        assert_eq!(
            preview_ctx(MIN_DECODE),
            192,
            "1.1 s: 3 s of positions, rounded up"
        );
        assert_eq!(preview_ctx(s), 128, "exactly 1 s");
        assert_eq!(preview_ctx(s + 1), 192, "one sample over");
        assert_eq!(preview_ctx(10 * s), 576);
        assert_eq!(preview_ctx(28 * s), 1472);
        assert_eq!(
            preview_ctx(29 * s),
            FULL_CTX,
            "1500 would round up past the window"
        );
        assert_eq!(preview_ctx(30 * s), FULL_CTX);
        assert_eq!(preview_tokens(s), 28);
        assert_eq!(preview_tokens(s + 1), 40);
    }

    #[test]
    fn the_shortest_speech_span_is_three_silero_frames() {
        // whisper.cpp keeps a run of whole 32 ms frames only when it is longer than the minimum.
        const FRAME_MS: i32 = 32;
        let kept = |frames: i32| frames * FRAME_MS > VAD_MIN_SPEECH_MS;
        assert!(!kept(2), "a 2-frame bump of distant mumble");
        assert!(kept(3), "one frame under the shortest word measured");
        assert!(kept(4), "the shortest lone word of the live check");
    }

    #[test]
    fn language_codes_map_to_whisper_ids() {
        assert_eq!(lang_id(&LangCode("en".into())).unwrap(), 0);
        assert!(lang_id(&LangCode("uk".into())).is_ok());
        assert!(lang_id(&LangCode("xx".into())).is_err());
        assert!(lang_id(&LangCode("auto".into())).is_err());
    }
}
