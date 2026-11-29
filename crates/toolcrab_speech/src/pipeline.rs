//! Turns a window of recorded audio into chunk texts through a Vad and a Recognizer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::cut::{MAX_CHUNK, final_chunks};
use crate::engine::{Recognizer, Result, Vad};
use crate::filter::{clean, draft_text, heard, speech_within};
use crate::language::{Detection, Source, confident, hint, resolve};
use crate::{LangCode, SAMPLE_RATE, Span};

/// Speech the unfinished audio needs before `preview` decodes it while its last span still runs:
/// 0.7 s. Ours. Closed spans need none: a lone word of 0.3-0.8 s otherwise showed only as its
/// final chunk, 3.6-4.8 s after it was said.
pub const PREVIEW_MIN_SPEECH: u32 = SAMPLE_RATE * 7 / 10;
/// Speech after the end of the last draft's that makes a new draft worth decoding: 0.25 s,
/// Silero's shortest span; less is the detector's jitter at the end of the same words. Ours.
pub const NEW_SPEECH: u32 = SAMPLE_RATE / 4;
/// Audio kept after the last speech of a draft, on top of the detector's own pad: 200 ms. The
/// decoder invents words on the silence or noise after speech, so the rest is left out. Ours.
pub const DRAFT_PAD: u32 = SAMPLE_RATE / 5;
/// The last span of the audio is closed when it ends this long before the audio does: 200 ms.
/// Over 22k growing windows of the fixtures no last span ended 1-399 ms before the audio end: a
/// running one ends at it, a closed one 400 ms or more before it (500 ms of silence less the pad).
pub const SPAN_CLOSED: u32 = SAMPLE_RATE / 5;

/// What languages a dictation may be in and how they are chosen.
#[derive(Debug, Clone)]
pub struct Policy {
    /// The languages detection chooses among; with exactly one there is no detection but for
    /// `Carry::listen`. Never empty.
    pub languages: Vec<LangCode>,
    /// The language when nothing better is known; `None`: the weak detection of the chunk
    /// (`language::resolve`).
    pub fallback: Option<LangCode>,
    /// The last confident language of an earlier dictation.
    pub remembered: Option<LangCode>,
    /// `false`: only the first chunk of the dictation is detected, the rest follow it.
    pub detect_every_chunk: bool,
}

/// What one window of a dictation leaves for the next one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Carry {
    /// The language of the last confident chunk reported so far.
    pub last_confident: Option<LangCode>,
    /// The first chunk of the dictation has been detected and reported.
    pub first_done: bool,
    /// Final chunks (absolute samples) held back with their detections: no confident language
    /// was known yet to resolve them by.
    pub held: Vec<(Span, Option<Detection>)>,
    /// Learn the spoken language over all offered languages for `hint`: from the detections of
    /// several chosen languages, or with one from a single detection of the first chunk, which
    /// turns this off. Off: no detection runs for it.
    pub listen: bool,
    /// The language to suggest (`language::hint`) from the first chunk that gave one while
    /// `listen`; never changes the language a chunk is decoded in.
    pub hint: Option<LangCode>,
}

/// One decoded chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkText {
    /// Absolute samples of the dictation.
    pub span: Span,
    pub lang: LangCode,
    /// The raw probability of the chunk's own detection; `None` when it was not detected.
    pub p: Option<f32>,
    pub source: Source,
    /// Never empty.
    pub text: String,
    /// A stock phrase or an invented segment was dropped from the text (`filter::clean`,
    /// `filter::heard`).
    pub dropped_stock: bool,
    pub decode_ms: u32,
}

/// Decodes the final chunks (`cut::final_chunks`) of `audio`, a window that starts at absolute
/// sample `offset` of a dictation, from absolute sample `from` on (the chunks before it are
/// reported), and reports each one with text through `on_chunk`, in order. `last`: the dictation
/// ended, every chunk is final. Without `last`, final chunks wait in `carry.held` until a
/// confident language is known, since a weak chunk may take a later chunk's. Returns the absolute
/// sample up to which the audio is consumed, at least `from`. Once `abort` is set it returns
/// early, the chunks reported so far consumed. An error leaves the chunks already reported.
#[allow(clippy::too_many_arguments)]
pub fn transcribe_window(
    audio: &[f32],
    offset: u32,
    from: u32,
    last: bool,
    carry: &mut Carry,
    vad: &mut dyn Vad,
    rec: &mut dyn Recognizer,
    policy: &Policy,
    abort: &AtomicBool,
    on_chunk: &mut dyn FnMut(ChunkText),
) -> Result<u32> {
    let from = from.max(offset);
    let aborted = || abort.load(Ordering::Relaxed);
    if aborted() {
        return Ok(from);
    }
    let len = u32::try_from(audio.len())?;
    let speech = vad.speech(audio)?;
    let (all, next) = final_chunks(audio, &speech, last);
    let skip = from - offset;
    let chunks: Vec<Span> = all
        .iter()
        .filter(|c| c.end > skip)
        .map(|c| Span {
            start: c.start.max(skip),
            end: c.end,
        })
        .collect();
    let absolute = |c: &Span| Span {
        start: offset + c.start,
        end: offset + c.end,
    };
    let samples = |s: &Span| &audio[s.start.min(len) as usize..s.end.min(len) as usize];

    let only = match policy.languages.as_slice() {
        [one] => Some(one),
        _ => None,
    };
    let mut detections = Vec::with_capacity(chunks.len());
    let mut window_hint = None;
    if only.is_none() {
        // Last to first: the first decode then follows the detection of its own audio, which
        // the recognizer may reuse (`Whisper` skips the second encoder pass).
        for (i, c) in chunks.iter().enumerate().rev() {
            if aborted() {
                return Ok(from);
            }
            let held = carry.held.iter().find(|(s, _)| *s == absolute(c));
            let wanted = policy.detect_every_chunk || (i == 0 && !carry.first_done);
            detections.push(match held {
                Some((_, d)) => d.clone(),
                None if wanted => {
                    let detected = rec.detect(samples(c), &policy.languages)?;
                    let speech = speech_within(&speech, *c);
                    if carry.listen
                        && let Some(lang) = hint(detected.any.as_ref(), speech, &policy.languages)
                    {
                        window_hint = Some(lang);
                    }
                    detected.among
                }
                None => None,
            });
        }
        detections.reverse();
        carry.hint = carry.hint.take().or(window_hint);
        let known =
            carry.last_confident.is_some() || detections.iter().any(|d| confident(d).is_some());
        if !last && !known && !chunks.is_empty() {
            carry.held = chunks.iter().map(absolute).zip(detections).collect();
            return Ok(from);
        }
    }
    carry.held.clear();
    let langs = match only {
        Some(lang) => vec![(lang.clone(), Source::Only); chunks.len()],
        None => languages(&detections, carry, policy),
    };

    let mut consumed = from;
    for (i, (c, (lang, source))) in chunks.iter().zip(langs).enumerate() {
        if aborted() {
            return Ok(consumed);
        }
        // Right before the decode of the same audio, which then reuses its encoder pass. Its
        // error only costs the hint.
        if i == 0 && only.is_some() && carry.listen {
            carry.listen = false;
            if let Ok(detected) = rec.detect(samples(c), &policy.languages) {
                let speech = speech_within(&speech, *c);
                carry.hint = hint(detected.any.as_ref(), speech, &policy.languages);
            }
        }
        let started = Instant::now();
        let segments = rec.decode(samples(c), lang.clone(), abort)?;
        if aborted() {
            return Ok(consumed);
        }
        let decode_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
        let detection = detections.get(i).and_then(Option::as_ref);
        if let Some(l) = detections.get(i).and_then(confident) {
            carry.last_confident = Some(l.clone());
        }
        if i == 0 && detection.is_some() {
            carry.first_done = true;
        }
        let kept = heard(&segments, &within(&speech, *c));
        let (text, dropped) = clean(&kept);
        let dropped_stock = dropped || kept.len() < segments.len();
        if !text.is_empty() {
            on_chunk(ChunkText {
                span: absolute(c),
                lang,
                p: detection.map(|d| d.p),
                source,
                text,
                dropped_stock,
                decode_ms,
            });
        }
        consumed = offset + c.end.min(len);
    }
    Ok(consumed.max(offset + next))
}

/// A draft `preview` decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    /// The absolute sample up to which its speech needs no new draft: where the speech it
    /// decoded ends, or where its last span starts while that span still runs, so that the span
    /// once closed is decoded again with all its words.
    pub speech_to: u32,
    /// The non-speech after its last span up to the end of the audio, in samples: the pause the
    /// speaker is in; under `SPAN_CLOSED` while that span runs.
    pub silence: u32,
    /// `None`: the text looks invented or loops (`filter::draft_text`); the draft shown before
    /// stays.
    pub text: Option<String>,
}

/// A draft of `audio`, the end of a dictation after its reported chunks that starts at absolute
/// sample `offset`: text that a later chunk replaces. Only the last `MAX_CHUNK` of `audio` is
/// looked at, and only its speech is decoded: from the first speech to the end of the last plus
/// `DRAFT_PAD`. `None`, with nothing decoded, when that holds less than `PREVIEW_MIN_SPEECH` of
/// speech while its last span still runs (ends within `SPAN_CLOSED` of the end), less than
/// `NEW_SPEECH` of it after absolute sample `after` (the last draft's `Draft::speech_to`; 0 when
/// no draft stands) or `abort` is set. Closed speech, decoded once per pause, goes through
/// `Recognizer::decode`: the narrow audio context of `Recognizer::preview` gave a lone comma or
/// "'s" for 11 of 12 reads of four lone words. Running speech goes through the cheaper preview.
/// The language is the only one, the last confident one when the dictation follows its first
/// chunk, else the draft's own detection; `carry` is not changed, so the chunks' languages are
/// what they would be without drafts.
#[allow(clippy::too_many_arguments)]
pub fn preview(
    audio: &[f32],
    offset: u32,
    after: u32,
    carry: &Carry,
    vad: &mut dyn Vad,
    rec: &mut dyn Recognizer,
    policy: &Policy,
    abort: &AtomicBool,
) -> Result<Option<Draft>> {
    let aborted = || abort.load(Ordering::Relaxed);
    let skipped = audio.len().saturating_sub(MAX_CHUNK as usize);
    let tail = &audio[skipped..];
    let offset = offset + u32::try_from(skipped)?;
    if aborted() {
        return Ok(None);
    }
    let speech = vad.speech(tail)?;
    let spoken: u32 = speech.iter().map(|s| s.end - s.start).sum();
    let (Some(first), Some(last)) = (speech.first(), speech.last()) else {
        return Ok(None);
    };
    let since = Span {
        start: after.saturating_sub(offset),
        end: u32::MAX,
    };
    let len = u32::try_from(tail.len())?;
    let running = last.end.saturating_add(SPAN_CLOSED) > len;
    if (running && spoken < PREVIEW_MIN_SPEECH) || speech_within(&speech, since) < NEW_SPEECH {
        return Ok(None);
    }
    let decoded = Span {
        start: first.start,
        end: last.end.saturating_add(DRAFT_PAD).min(len),
    };
    let samples = &tail[decoded.start as usize..decoded.end as usize];
    let known = carry.last_confident.clone();
    let lang = match policy.languages.as_slice() {
        [one] => Some(one.clone()),
        _ if !policy.detect_every_chunk => known.clone(),
        _ => None,
    };
    let otherwise = known
        .or_else(|| policy.fallback.clone())
        .or_else(|| policy.languages.first().cloned())
        .unwrap_or(LangCode("en".into()));
    let segments = if !running {
        let lang = match lang {
            Some(lang) => lang,
            None => rec
                .detect(samples, &policy.languages)?
                .among
                .map_or(otherwise, |d| d.lang),
        };
        if aborted() {
            return Ok(None);
        }
        rec.decode(samples, lang, abort)?
    } else {
        rec.preview(samples, lang, &policy.languages, otherwise, abort)?
    };
    if aborted() {
        return Ok(None);
    }
    Ok(Some(Draft {
        speech_to: offset + if running { last.start } else { last.end },
        silence: len.saturating_sub(last.end),
        text: draft_text(&segments, &within(&speech, decoded)),
    }))
}

/// The parts of `speech` inside `span`, in the samples of `span`.
fn within(speech: &[Span], span: Span) -> Vec<Span> {
    speech
        .iter()
        .map(|s| Span {
            start: s.start.max(span.start) - span.start,
            end: s.end.min(span.end).saturating_sub(span.start),
        })
        .filter(|s| s.start < s.end)
        .collect()
}

/// The language of each chunk: `resolve` over the window, with the earlier windows' last
/// confident language standing as a confident chunk before the first.
fn languages(
    detections: &[Option<Detection>],
    carry: &Carry,
    policy: &Policy,
) -> Vec<(LangCode, Source)> {
    let earlier = carry
        .last_confident
        .clone()
        .map(|lang| Detection { lang, p: 1.0 });
    let batch: Vec<Option<Detection>> = earlier
        .iter()
        .cloned()
        .map(Some)
        .chain(detections.iter().cloned())
        .collect();
    let english = LangCode("en".into());
    let first = policy.languages.first().unwrap_or(&english);
    resolve(
        &batch,
        policy.remembered.as_ref(),
        policy.fallback.as_ref(),
        first,
    )
    .chunks
    .into_iter()
    .skip(usize::from(earlier.is_some()))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SAMPLE_RATE;
    use crate::engine::{Detected, Segment};

    const MS: u32 = SAMPLE_RATE / 1000;

    fn code(s: &str) -> LangCode {
        LangCode(s.to_string())
    }

    /// The sample value of speech piece `id`; the fakes tell pieces apart by it.
    fn level(id: u32) -> f32 {
        0.1 + id as f32 * 0.01
    }

    /// Silence and speech pieces of the given lengths in ms; `Some(id)` is speech.
    fn audio(parts: &[(u32, Option<u32>)]) -> Vec<f32> {
        parts
            .iter()
            .flat_map(|&(ms, id)| std::iter::repeat_n(id.map_or(0.0, level), (ms * MS) as usize))
            .collect()
    }

    /// Speech is every run of non-zero samples.
    struct FakeVad;

    impl Vad for FakeVad {
        fn speech(&mut self, audio: &[f32]) -> Result<Vec<Span>> {
            let mut out: Vec<Span> = Vec::new();
            for (i, &x) in audio.iter().enumerate() {
                let i = i as u32;
                match out.last_mut() {
                    Some(s) if x != 0.0 && s.end == i => s.end = i + 1,
                    _ if x != 0.0 => out.push(Span {
                        start: i,
                        end: i + 1,
                    }),
                    _ => {}
                }
            }
            Ok(out)
        }
    }

    #[derive(Default, Clone)]
    struct Script {
        detection: Option<(&'static str, f32)>,
        segments: Vec<&'static str>,
        /// The lowest and the mean token probability of each segment; 1 when unset.
        confidence: Option<(f32, f32)>,
        fail: bool,
        abort_during: bool,
    }

    /// Answers per piece id, the id read from a chunk's first sample.
    #[derive(Default)]
    struct FakeRec {
        scripts: Vec<Script>,
        detected: Vec<u32>,
        decoded: Vec<(u32, String)>,
        /// The samples of each decode.
        lens: Vec<usize>,
        /// Decodes that came through `Recognizer::preview`.
        previews: usize,
        abort: Option<std::sync::Arc<AtomicBool>>,
    }

    fn id_of(audio: &[f32]) -> u32 {
        ((audio[0] - 0.1) * 100.0).round() as u32
    }

    impl Recognizer for FakeRec {
        fn preview(
            &mut self,
            audio: &[f32],
            lang: Option<LangCode>,
            among: &[LangCode],
            otherwise: LangCode,
            abort: &AtomicBool,
        ) -> Result<Vec<Segment>> {
            self.previews += 1;
            let lang = match lang {
                Some(lang) => lang,
                None => self
                    .detect(audio, among)?
                    .among
                    .map_or(otherwise, |d| d.lang),
            };
            self.decode(audio, lang, abort)
        }

        /// The script's detection is the winner over all offered languages.
        fn detect(&mut self, audio: &[f32], among: &[LangCode]) -> Result<Detected> {
            let id = id_of(audio);
            self.detected.push(id);
            let any = self.scripts[id as usize]
                .detection
                .map(|(l, p)| Detection { lang: code(l), p });
            Ok(Detected {
                among: any.clone().filter(|d| among.contains(&d.lang)),
                any,
            })
        }

        fn decode(
            &mut self,
            audio: &[f32],
            lang: LangCode,
            _: &AtomicBool,
        ) -> Result<Vec<Segment>> {
            let id = id_of(audio);
            self.decoded.push((id, lang.0));
            self.lens.push(audio.len());
            let s = &self.scripts[id as usize];
            if s.abort_during {
                self.abort.as_ref().unwrap().store(true, Ordering::Relaxed);
            }
            if s.fail {
                return Err("decode failed".into());
            }
            let (p_min, p_mean) = s.confidence.unwrap_or((1.0, 1.0));
            let span = Span {
                start: 0,
                end: audio.len() as u32,
            };
            Ok(s.segments
                .iter()
                .map(|t| Segment {
                    p_min,
                    p_mean,
                    ..Segment::sure(*t, span)
                })
                .collect())
        }
    }

    fn said(lang: &'static str, p: f32, text: &'static str) -> Script {
        Script {
            detection: Some((lang, p)),
            segments: vec![text],
            ..Script::default()
        }
    }

    fn policy(languages: &[&str]) -> Policy {
        Policy {
            languages: languages.iter().map(|l| code(l)).collect(),
            fallback: Some(code("ru")),
            remembered: None,
            detect_every_chunk: true,
        }
    }

    struct Run {
        chunks: Vec<ChunkText>,
        consumed: u32,
    }

    fn run(
        audio: &[f32],
        offset: u32,
        last: bool,
        carry: &mut Carry,
        rec: &mut FakeRec,
        policy: &Policy,
        abort: &AtomicBool,
    ) -> Result<Run> {
        run_from(audio, offset, offset, last, carry, rec, policy, abort)
    }

    /// `run` of a window at `offset` whose chunks before `from` are reported.
    #[allow(clippy::too_many_arguments)]
    fn run_from(
        audio: &[f32],
        offset: u32,
        from: u32,
        last: bool,
        carry: &mut Carry,
        rec: &mut FakeRec,
        policy: &Policy,
        abort: &AtomicBool,
    ) -> Result<Run> {
        let mut chunks = Vec::new();
        let consumed = transcribe_window(
            audio,
            offset,
            from,
            last,
            carry,
            &mut FakeVad,
            rec,
            policy,
            abort,
            &mut |c| chunks.push(c),
        )?;
        Ok(Run { chunks, consumed })
    }

    fn once(audio: &[f32], rec: &mut FakeRec, policy: &Policy) -> Run {
        run(
            audio,
            0,
            true,
            &mut Carry::default(),
            rec,
            policy,
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    fn summary(r: &Run) -> Vec<(&str, Source, Option<f32>, &str)> {
        r.chunks
            .iter()
            .map(|c| (c.lang.0.as_str(), c.source, c.p, c.text.as_str()))
            .collect()
    }

    /// Three 3 s pieces, ids 0..3, with 2.5 s of silence between and around them.
    fn three() -> Vec<f32> {
        audio(&[
            (500, None),
            (3_000, Some(0)),
            (2_500, None),
            (3_000, Some(1)),
            (2_500, None),
            (3_000, Some(2)),
            (500, None),
        ])
    }

    #[test]
    fn weak_chunks_take_their_language_through_resolve() {
        let mut rec = FakeRec {
            scripts: vec![
                said("uk", 0.3, " Один."),
                said("en", 0.9, " Two."),
                Script {
                    detection: None,
                    segments: vec![" Три."],
                    ..Script::default()
                },
            ],
            ..FakeRec::default()
        };
        let got = once(&three(), &mut rec, &policy(&["uk", "ru", "en"]));
        assert_eq!(
            summary(&got),
            [
                ("en", Source::Next, Some(0.3), "Один."),
                ("en", Source::Detected, Some(0.9), "Two."),
                ("en", Source::Previous, None, "Три."),
            ]
        );
        assert_eq!(
            rec.detected,
            [2, 1, 0],
            "the first decode follows its own detection"
        );
        assert_eq!(
            rec.decoded.iter().map(|d| d.0).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_eq!(
            rec.decoded.iter().map(|d| d.1.as_str()).collect::<Vec<_>>(),
            ["en"; 3]
        );
    }

    #[test]
    fn all_weak_uses_remembered_then_fallback() {
        let scripts = vec![
            said("uk", 0.2, " A."),
            said("en", 0.1, " B."),
            said("uk", 0.4, " C."),
        ];
        let mut rec = FakeRec {
            scripts: scripts.clone(),
            ..FakeRec::default()
        };
        let got = once(&three(), &mut rec, &policy(&["uk", "ru", "en"]));
        assert!(
            got.chunks
                .iter()
                .all(|c| c.lang == code("ru") && c.source == Source::Fallback)
        );
        let mut rec = FakeRec {
            scripts,
            ..FakeRec::default()
        };
        let remembered = Policy {
            remembered: Some(code("en")),
            ..policy(&["uk", "ru", "en"])
        };
        let got = once(&three(), &mut rec, &remembered);
        assert!(
            got.chunks
                .iter()
                .all(|c| c.lang == code("en") && c.source == Source::Remembered)
        );
    }

    #[test]
    fn all_weak_without_a_fallback_keeps_each_chunks_own_detection() {
        let mut rec = FakeRec {
            scripts: vec![
                said("uk", 0.2, " A."),
                said("en", 0.1, " B."),
                said("uk", 0.4, " C."),
            ],
            ..FakeRec::default()
        };
        let auto = Policy {
            fallback: None,
            ..policy(&["uk", "ru", "en"])
        };
        let got = once(&three(), &mut rec, &auto);
        let langs: Vec<(&str, Source)> = got
            .chunks
            .iter()
            .map(|c| (c.lang.0.as_str(), c.source))
            .collect();
        assert_eq!(
            langs,
            [
                ("uk", Source::Weak),
                ("en", Source::Weak),
                ("uk", Source::Weak)
            ]
        );
    }

    #[test]
    fn one_language_skips_detection() {
        let mut rec = FakeRec {
            scripts: vec![
                said("en", 0.9, " A."),
                said("en", 0.9, " B."),
                said("en", 0.9, " C."),
            ],
            ..FakeRec::default()
        };
        let mut carry = Carry::default();
        let got = run(
            &three(),
            0,
            true,
            &mut carry,
            &mut rec,
            &policy(&["uk"]),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(rec.detected.is_empty());
        assert_eq!(
            summary(&got),
            [
                ("uk", Source::Only, None, "A."),
                ("uk", Source::Only, None, "B."),
                ("uk", Source::Only, None, "C.")
            ]
        );
        assert_eq!(carry, Carry::default());
    }

    /// `once` of `audio` with `Carry::listen` as given; the run and the carry after it.
    fn listening(audio: &[f32], rec: &mut FakeRec, p: &Policy, listen: bool) -> (Run, Carry) {
        let mut carry = Carry {
            listen,
            ..Carry::default()
        };
        let got = run(audio, 0, true, &mut carry, rec, p, &AtomicBool::new(false)).unwrap();
        (got, carry)
    }

    #[test]
    fn several_languages_hint_from_their_own_detections_without_another() {
        let scripts = vec![
            said("en", 0.9, " A."),
            said("de", 0.95, " B."),
            said("fr", 0.99, " C."),
        ];
        let p = policy(&["uk", "ru", "en"]);
        let mut quiet = FakeRec {
            scripts: scripts.clone(),
            ..FakeRec::default()
        };
        let (without, carry) = listening(&three(), &mut quiet, &p, false);
        assert_eq!(carry.hint, None);
        let mut rec = FakeRec {
            scripts,
            ..FakeRec::default()
        };
        let (with, carry) = listening(&three(), &mut rec, &p, true);
        assert_eq!(
            carry.hint,
            Some(code("de")),
            "the first chunk that gave one"
        );
        assert!(carry.listen);
        assert_eq!(rec.detected, quiet.detected, "no detection of its own");
        assert_eq!(rec.decoded, quiet.decoded);
        assert_eq!(spans(&with.chunks), spans(&without.chunks));
        assert_eq!(summary(&with), summary(&without));
    }

    #[test]
    fn no_hint_for_a_chosen_language_or_an_unsure_one() {
        let hint_of = |detection: (&'static str, f32), langs: &[&str]| {
            let mut rec = FakeRec {
                scripts: vec![
                    Script {
                        detection: Some(detection),
                        segments: vec![" A."],
                        ..Script::default()
                    };
                    3
                ],
                ..FakeRec::default()
            };
            listening(&three(), &mut rec, &policy(langs), true).1.hint
        };
        assert_eq!(hint_of(("ru", 0.99), &["uk", "ru", "en"]), None);
        assert_eq!(hint_of(("en", 0.99), &["en"]), None);
        assert_eq!(hint_of(("de", 0.69), &["uk", "en"]), None);
        assert_eq!(hint_of(("de", 0.69), &["en"]), None);
        assert_eq!(hint_of(("de", 0.7), &["uk", "en"]), Some(code("de")));
        assert_eq!(hint_of(("de", 0.7), &["en"]), Some(code("de")));
    }

    #[test]
    fn a_hint_needs_two_seconds_of_speech_in_the_chunk() {
        let hint_of = |speech_ms: u32, langs: &[&str]| {
            let mut rec = FakeRec {
                scripts: vec![said("de", 0.9, " A.")],
                ..FakeRec::default()
            };
            let piece = audio(&[(500, None), (speech_ms, Some(0)), (2_500, None)]);
            let (got, carry) = listening(&piece, &mut rec, &policy(langs), true);
            assert_eq!(got.chunks.len(), 1);
            carry.hint
        };
        for langs in [&["en"][..], &["uk", "en"]] {
            assert_eq!(hint_of(2_000, langs), Some(code("de")), "{langs:?}");
            assert_eq!(hint_of(1_999, langs), None, "{langs:?}");
        }
    }

    #[test]
    fn one_language_listens_with_one_detection_of_the_first_chunk() {
        let scripts = vec![
            said("de", 0.9, " A."),
            said("de", 0.9, " B."),
            said("de", 0.9, " C."),
        ];
        let p = policy(&["en"]);
        let mut quiet = FakeRec {
            scripts: scripts.clone(),
            ..FakeRec::default()
        };
        let (without, carry) = listening(&three(), &mut quiet, &p, false);
        assert!(quiet.detected.is_empty(), "off: no detection at all");
        assert_eq!(carry, Carry::default());

        let mut rec = FakeRec {
            scripts,
            ..FakeRec::default()
        };
        let abort = AtomicBool::new(false);
        let audio = three();
        let mut carry = Carry {
            listen: true,
            ..Carry::default()
        };
        let split = 12_000 * MS;
        let first = run(
            &audio[..split as usize],
            0,
            false,
            &mut carry,
            &mut rec,
            &p,
            &abort,
        )
        .unwrap();
        assert_eq!(rec.detected, [0]);
        assert_eq!(
            (carry.listen, carry.hint.clone()),
            (false, Some(code("de")))
        );
        let rest = run_from(
            &audio,
            0,
            first.consumed,
            true,
            &mut carry,
            &mut rec,
            &p,
            &abort,
        )
        .unwrap();
        assert_eq!(rec.detected, [0], "once per dictation");
        assert_eq!(rec.decoded, quiet.decoded, "all in en");
        assert_eq!(
            summary(&rest),
            [
                ("en", Source::Only, None, "B."),
                ("en", Source::Only, None, "C.")
            ]
        );
        let chunks: Vec<ChunkText> = first.chunks.into_iter().chain(rest.chunks).collect();
        assert_eq!(spans(&chunks), spans(&without.chunks));
    }

    #[test]
    fn first_chunk_only_detection_follows_the_first_across_windows() {
        let scripts = vec![
            said("uk", 0.8, " A."),
            said("en", 0.9, " B."),
            said("en", 0.9, " C."),
        ];
        let mut rec = FakeRec {
            scripts,
            ..FakeRec::default()
        };
        let p = Policy {
            detect_every_chunk: false,
            ..policy(&["uk", "ru", "en"])
        };
        let abort = AtomicBool::new(false);
        let audio = three();
        let mut carry = Carry::default();
        let split = 12_000 * MS;
        let first = run(
            &audio[..split as usize],
            0,
            false,
            &mut carry,
            &mut rec,
            &p,
            &abort,
        )
        .unwrap();
        assert_eq!(summary(&first), [("uk", Source::Detected, Some(0.8), "A.")]);
        assert_eq!(rec.detected, [0]);
        assert!(carry.first_done);
        let second = run_from(
            &audio,
            0,
            first.consumed,
            true,
            &mut carry,
            &mut rec,
            &p,
            &abort,
        )
        .unwrap();
        assert_eq!(
            summary(&second),
            [
                ("uk", Source::Previous, None, "B."),
                ("uk", Source::Previous, None, "C.")
            ]
        );
        assert_eq!(rec.detected, [0]);
    }

    #[test]
    fn stock_phrases_are_dropped_and_an_empty_chunk_is_not_reported() {
        let mut rec = FakeRec {
            scripts: vec![
                Script {
                    detection: Some(("ru", 0.9)),
                    segments: vec![" Привет.", " Продолжение следует..."],
                    ..Script::default()
                },
                Script {
                    detection: Some(("ru", 0.9)),
                    segments: vec![" Субтитры создавал DimaTorzok"],
                    ..Script::default()
                },
                said("ru", 0.9, " Пока."),
            ],
            ..FakeRec::default()
        };
        let got = once(&three(), &mut rec, &policy(&["uk", "ru", "en"]));
        let flags: Vec<_> = got
            .chunks
            .iter()
            .map(|c| (c.text.as_str(), c.dropped_stock))
            .collect();
        assert_eq!(flags, [("Привет.", true), ("Пока.", false)]);
        assert_eq!(rec.decoded.len(), 3);
        assert_eq!(got.consumed, three().len() as u32);
    }

    #[test]
    fn abort_before_does_nothing() {
        let mut rec = FakeRec {
            scripts: vec![said("uk", 0.9, " A."); 3],
            ..FakeRec::default()
        };
        let mut carry = Carry::default();
        let abort = AtomicBool::new(true);
        let got = run(
            &three(),
            4_000,
            true,
            &mut carry,
            &mut rec,
            &policy(&["uk", "en"]),
            &abort,
        )
        .unwrap();
        assert!(got.chunks.is_empty());
        assert_eq!(got.consumed, 4_000);
        assert!(rec.detected.is_empty() && rec.decoded.is_empty());
        assert_eq!(carry, Carry::default());
    }

    #[test]
    fn abort_during_a_decode_keeps_the_chunks_before_it() {
        let abort = std::sync::Arc::new(AtomicBool::new(false));
        let mut rec = FakeRec {
            scripts: vec![
                said("uk", 0.9, " A."),
                Script {
                    abort_during: true,
                    ..said("en", 0.9, " B.")
                },
                said("en", 0.9, " C."),
            ],
            abort: Some(abort.clone()),
            ..FakeRec::default()
        };
        let mut carry = Carry::default();
        let offset = 16_000;
        let got = run(
            &three(),
            offset,
            true,
            &mut carry,
            &mut rec,
            &policy(&["uk", "en"]),
            &abort,
        )
        .unwrap();
        assert_eq!(summary(&got), [("uk", Source::Detected, Some(0.9), "A.")]);
        assert_eq!(got.consumed, offset + 3_500 * MS);
        assert_eq!(rec.decoded.len(), 2);
        assert_eq!(carry.last_confident, Some(code("uk")));
    }

    #[test]
    fn a_decode_error_keeps_the_chunks_before_it() {
        let mut rec = FakeRec {
            scripts: vec![
                said("uk", 0.9, " A."),
                Script {
                    fail: true,
                    ..said("uk", 0.9, " B.")
                },
                said("uk", 0.9, " C."),
            ],
            ..FakeRec::default()
        };
        let mut chunks = Vec::new();
        let got = transcribe_window(
            &three(),
            0,
            0,
            true,
            &mut Carry::default(),
            &mut FakeVad,
            &mut rec,
            &policy(&["uk", "en"]),
            &AtomicBool::new(false),
            &mut |c| chunks.push(c),
        );
        assert!(got.is_err());
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].text, "A.");
    }

    /// Runs `audio` growing by `step_ms` from sample 0, each window from the consumed sample, then
    /// the whole as the last; the chunks, the detections made and the decodes made.
    fn grow(scripts: &[Script], audio: &[f32], p: &Policy, step_ms: u32) -> (Run, Vec<u32>, usize) {
        let mut rec = FakeRec {
            scripts: scripts.to_vec(),
            ..FakeRec::default()
        };
        let abort = AtomicBool::new(false);
        let mut carry = Carry::default();
        let (mut chunks, mut from) = (Vec::new(), 0);
        for t in (1..)
            .map(|k| (k * step_ms * MS) as usize)
            .take_while(|&t| t < audio.len())
        {
            let got =
                run_from(&audio[..t], 0, from, false, &mut carry, &mut rec, p, &abort).unwrap();
            assert!(got.consumed >= from && got.consumed as usize <= t);
            from = got.consumed;
            chunks.extend(got.chunks);
        }
        let got = run_from(audio, 0, from, true, &mut carry, &mut rec, p, &abort).unwrap();
        chunks.extend(got.chunks);
        let run = Run {
            chunks,
            consumed: got.consumed,
        };
        let mut detected = rec.detected;
        detected.sort_unstable();
        (run, detected, rec.decoded.len())
    }

    fn spans(c: &[ChunkText]) -> Vec<(Span, String, LangCode, Source)> {
        c.iter()
            .map(|c| (c.span, c.text.clone(), c.lang.clone(), c.source))
            .collect()
    }

    #[test]
    fn a_growing_window_gives_the_same_chunks_as_one_call() {
        let scripts = vec![
            said("uk", 0.9, " A."),
            said("en", 0.3, " B."),
            said("en", 0.9, " C."),
        ];
        let p = policy(&["uk", "ru", "en"]);
        let audio = three();
        let whole = once(
            &audio,
            &mut FakeRec {
                scripts: scripts.clone(),
                ..FakeRec::default()
            },
            &p,
        );
        for step_ms in [300, 1_000, 1_700, 3_500, 7_000, 20_000] {
            let (got, detected, decoded) = grow(&scripts, &audio, &p, step_ms);
            assert_eq!(spans(&got.chunks), spans(&whole.chunks), "step {step_ms}");
            assert_eq!(got.consumed, audio.len() as u32);
            assert_eq!((detected, decoded), (vec![0, 1, 2], 3), "each chunk once");
        }
    }

    #[test]
    fn weak_first_chunks_wait_for_a_confident_one_and_are_detected_once() {
        let scripts = vec![
            said("uk", 0.3, " A."),
            said("en", 0.2, " B."),
            said("en", 0.9, " C."),
        ];
        for p in [
            policy(&["uk", "ru", "en"]),
            Policy {
                fallback: None,
                ..policy(&["uk", "ru", "en"])
            },
        ] {
            let whole = once(
                &three(),
                &mut FakeRec {
                    scripts: scripts.clone(),
                    ..FakeRec::default()
                },
                &p,
            );
            assert_eq!(whole.chunks[0].source, Source::Next);
            for step_ms in [500, 1_000, 2_300] {
                let (got, detected, decoded) = grow(&scripts, &three(), &p, step_ms);
                assert_eq!(spans(&got.chunks), spans(&whole.chunks), "step {step_ms}");
                assert_eq!((detected, decoded), (vec![0, 1, 2], 3), "step {step_ms}");
            }
        }
    }

    #[test]
    fn all_weak_chunks_wait_for_the_stop() {
        let scripts = vec![
            said("uk", 0.3, " A."),
            said("en", 0.2, " B."),
            said("uk", 0.1, " C."),
        ];
        let p = policy(&["uk", "ru", "en"]);
        let whole = once(
            &three(),
            &mut FakeRec {
                scripts: scripts.clone(),
                ..FakeRec::default()
            },
            &p,
        );
        let (got, detected, decoded) = grow(&scripts, &three(), &p, 1_000);
        assert_eq!(spans(&got.chunks), spans(&whole.chunks));
        assert!(got.chunks.iter().all(|c| c.source == Source::Fallback));
        assert_eq!((detected, decoded), (vec![0, 1, 2], 3));
    }

    #[test]
    fn carry_brings_the_last_confident_language_into_the_next_window() {
        let mut rec = FakeRec {
            scripts: vec![
                said("en", 0.9, " A."),
                said("uk", 0.2, " B."),
                said("uk", 0.9, " C."),
            ],
            ..FakeRec::default()
        };
        let p = Policy {
            remembered: Some(code("ru")),
            ..policy(&["uk", "ru", "en"])
        };
        let abort = AtomicBool::new(false);
        let audio = three();
        let mut carry = Carry::default();
        let first = run(
            &audio[..7_000 * MS as usize],
            0,
            false,
            &mut carry,
            &mut rec,
            &p,
            &abort,
        )
        .unwrap();
        assert_eq!(summary(&first), [("en", Source::Detected, Some(0.9), "A.")]);
        assert_eq!(carry.last_confident, Some(code("en")));
        let second = run_from(
            &audio,
            0,
            first.consumed,
            true,
            &mut carry,
            &mut rec,
            &p,
            &abort,
        )
        .unwrap();
        assert_eq!(
            summary(&second),
            [
                ("en", Source::Previous, Some(0.2), "B."),
                ("uk", Source::Detected, Some(0.9), "C.")
            ]
        );
        assert_eq!(carry.last_confident, Some(code("uk")));
    }

    #[test]
    fn consumed_offset_arithmetic() {
        let offset = 10 * 60 * SAMPLE_RATE;
        let p = policy(&["uk", "en"]);
        let abort = AtomicBool::new(false);
        let rec = || FakeRec {
            scripts: vec![said("uk", 0.9, " A."); 3],
            ..FakeRec::default()
        };
        let go = |audio: &[f32], from_ms: u32, last: bool| {
            let from = offset + from_ms * MS;
            let mut carry = Carry::default();
            let got = run_from(
                audio,
                offset,
                from,
                last,
                &mut carry,
                &mut rec(),
                &p,
                &abort,
            );
            let got = got.unwrap();
            let spans: Vec<(u32, u32)> = got
                .chunks
                .iter()
                .map(|c| ((c.span.start - offset) / MS, (c.span.end - offset) / MS))
                .collect();
            ((got.consumed - offset) / MS, spans)
        };
        let speech_to_end = audio(&[
            (500, None),
            (3_000, Some(0)),
            (2_500, None),
            (2_000, Some(1)),
        ]);
        assert_eq!(go(&speech_to_end, 0, false), (6_000, vec![(500, 3_500)]));
        assert_eq!(go(&audio(&[(3_000, Some(0))]), 0, false), (0, vec![]));
        let quiet_tail = |ms| audio(&[(3_000, Some(0)), (ms, None)]);
        assert_eq!(go(&quiet_tail(3_000), 0, false), (0, vec![]));
        assert_eq!(go(&quiet_tail(3_001), 0, false), (5_001, vec![(0, 3_000)]));
        let silence = audio(&[(10_000, None)]);
        assert_eq!(go(&silence, 0, false), (9_000, vec![]));
        assert_eq!(go(&audio(&[(1_000, None)]), 0, false), (0, vec![]));
        assert_eq!(go(&silence, 0, true), (10_000, vec![]));
        assert_eq!(go(&[], 0, true), (0, vec![]));
        assert_eq!(
            go(&three(), 6_000, true),
            (15_000, vec![(6_000, 9_000), (11_500, 14_500)])
        );
        assert_eq!(
            go(&three(), 7_000, true).1[0],
            (7_000, 9_000),
            "cut at from"
        );
        assert_eq!(
            go(&silence, 9_500, false),
            (9_500, vec![]),
            "never before from"
        );
    }

    fn draft(audio: &[f32], carry: &Carry, rec: &mut FakeRec, p: &Policy) -> Option<String> {
        let no = AtomicBool::new(false);
        let got = preview(audio, 0, 0, carry, &mut FakeVad, rec, p, &no).unwrap();
        got.and_then(|d| d.text)
    }

    fn drafted(audio: &[f32], after: u32, rec: &mut FakeRec, p: &Policy) -> Option<Draft> {
        let no = AtomicBool::new(false);
        preview(
            audio,
            0,
            after,
            &Carry::default(),
            &mut FakeVad,
            rec,
            p,
            &no,
        )
        .unwrap()
    }

    #[test]
    fn a_preview_never_listens_for_a_hint() {
        let mut rec = FakeRec {
            scripts: vec![said("de", 0.9, " A.")],
            ..FakeRec::default()
        };
        let carry = Carry {
            listen: true,
            ..Carry::default()
        };
        let piece = audio(&[(3_000, Some(0))]);
        assert_eq!(
            draft(&piece, &carry, &mut rec, &policy(&["en"])),
            Some("A.".into())
        );
        assert!(rec.detected.is_empty());
    }

    #[test]
    fn a_preview_needs_enough_speech_counted_over_all_spans() {
        let scripts = vec![said("uk", 0.9, " A."), said("uk", 0.9, " B.")];
        let p = policy(&["uk"]);
        let carry = Carry::default();
        for (parts, want) in [
            (vec![(300, None), (700, Some(0))], Some("A.")),
            (vec![(300, None), (699, Some(0))], None),
            (
                vec![(400, Some(0)), (500, None), (300, Some(1))],
                Some("A."),
            ),
            (vec![(400, Some(0)), (500, None), (299, Some(1))], None),
            (vec![(5_000, None)], None),
            (vec![], None),
        ] {
            let mut rec = FakeRec {
                scripts: scripts.clone(),
                ..FakeRec::default()
            };
            let got = draft(&audio(&parts), &carry, &mut rec, &p);
            assert_eq!(got.as_deref(), want, "{parts:?}");
            assert_eq!(rec.decoded.len(), usize::from(want.is_some()), "{parts:?}");
        }
    }

    #[test]
    fn a_closed_span_needs_no_minimum_speech_for_a_preview() {
        let p = policy(&["uk"]);
        let run = |parts: &[(u32, Option<u32>)]| {
            let mut rec = FakeRec {
                scripts: vec![said("uk", 0.9, " A.")],
                ..FakeRec::default()
            };
            let got = drafted(&audio(parts), 0, &mut rec, &p);
            let how = match (rec.decoded.len(), rec.previews) {
                (0, _) => "none",
                (1, 0) => "decode",
                (1, 1) => "preview",
                _ => "more",
            };
            (got.map(|d| (d.speech_to / MS, d.text)), how)
        };
        let a = || Some("A.".to_string());
        let word = |ms, silence| [(300, None), (ms, Some(0)), (silence, None)];
        assert_eq!(
            run(&word(400, 199)),
            (None, "none"),
            "just under SPAN_CLOSED: runs"
        );
        assert_eq!(
            run(&word(400, 200)),
            (Some((700, a())), "decode"),
            "exactly SPAN_CLOSED"
        );
        assert_eq!(run(&word(400, 3_000)), (Some((700, a())), "decode"));
        assert_eq!(
            run(&word(699, 200)),
            (Some((999, a())), "decode"),
            "just under the minimum"
        );
        assert_eq!(
            run(&word(700, 200)),
            (Some((1_000, a())), "decode"),
            "at it"
        );
        assert_eq!(
            run(&word(699, 0)),
            (None, "none"),
            "running, just under the minimum"
        );
        assert_eq!(
            run(&word(700, 0)),
            (Some((300, a())), "preview"),
            "running, at it"
        );
        assert_eq!(
            run(&word(250, 200)),
            (Some((550, a())), "decode"),
            "NEW_SPEECH still counts"
        );
        assert_eq!(run(&word(249, 200)), (None, "none"));
        assert_eq!(SPAN_CLOSED, 200 * MS);
    }

    #[test]
    fn a_draft_of_a_running_span_is_decoded_again_once_the_span_closes() {
        let p = policy(&["uk"]);
        let run = |parts: &[(u32, Option<u32>)], after_ms: u32| {
            let mut rec = FakeRec {
                scripts: vec![said("uk", 0.9, " A.")],
                ..FakeRec::default()
            };
            let got = drafted(&audio(parts), after_ms * MS, &mut rec, &p);
            got.map(|d| d.speech_to / MS)
        };
        let running = [(300, None), (1_500, Some(0))];
        assert_eq!(run(&running, 0), Some(300), "its words may go on");
        let grew = [(300, None), (1_600, Some(0))];
        assert_eq!(run(&grew, 300), Some(300), "still running");
        let closed = [(300, None), (1_600, Some(0)), (600, None)];
        assert_eq!(run(&closed, 300), Some(1_900), "closed: decoded once more");
        assert_eq!(run(&closed, 1_900), None, "and only once");
    }

    #[test]
    fn a_preview_decodes_the_last_max_chunk_from_its_first_speech() {
        let mut rec = FakeRec {
            scripts: vec![said("uk", 0.9, " Old."), said("uk", 0.9, " New.")],
            ..FakeRec::default()
        };
        let long = audio(&[
            (2_000, Some(0)),
            (MAX_CHUNK / MS - 1_500, None),
            (1_000, Some(1)),
            (500, None),
        ]);
        let got = draft(&long, &Carry::default(), &mut rec, &policy(&["uk"]));
        assert_eq!(got.as_deref(), Some("New."));
        assert_eq!(rec.decoded, [(1, "uk".to_string())]);
    }

    #[test]
    fn a_preview_language_never_touches_the_carry() {
        let speech = audio(&[(200, None), (1_500, Some(0))]);
        let detecting = |detection, carry: &Carry, p: &Policy| {
            let mut rec = FakeRec {
                scripts: vec![Script {
                    detection,
                    segments: vec![" A."],
                    ..Script::default()
                }],
                ..FakeRec::default()
            };
            let before = carry.clone();
            assert_eq!(draft(&speech, carry, &mut rec, p).as_deref(), Some("A."));
            assert_eq!(*carry, before);
            (rec.detected.len(), rec.decoded[0].1.clone())
        };
        let known = Carry {
            last_confident: Some(code("en")),
            ..Carry::default()
        };
        let empty = Carry::default();
        let all = policy(&["uk", "ru", "en"]);
        let first_only = Policy {
            detect_every_chunk: false,
            ..all.clone()
        };
        assert_eq!(
            detecting(Some(("uk", 0.9)), &known, &policy(&["ru"])),
            (0, "ru".into())
        );
        assert_eq!(
            detecting(Some(("uk", 0.9)), &known, &first_only),
            (0, "en".into())
        );
        assert_eq!(
            detecting(Some(("uk", 0.9)), &empty, &first_only),
            (1, "uk".into())
        );
        assert_eq!(
            detecting(Some(("uk", 0.2)), &known, &all),
            (1, "uk".into()),
            "weak is fine"
        );
        assert_eq!(detecting(None, &known, &all), (1, "en".into()));
        assert_eq!(detecting(None, &empty, &all), (1, "ru".into()));
        let auto = Policy {
            fallback: None,
            ..all.clone()
        };
        assert_eq!(detecting(None, &empty, &auto), (1, "uk".into()));
    }

    #[test]
    fn an_aborted_preview_gives_nothing() {
        let speech = audio(&[(1_500, Some(0))]);
        let mut rec = FakeRec {
            scripts: vec![said("uk", 0.9, " A.")],
            ..FakeRec::default()
        };
        let set = AtomicBool::new(true);
        let p = policy(&["uk", "en"]);
        let got = preview(
            &speech,
            0,
            0,
            &Carry::default(),
            &mut FakeVad,
            &mut rec,
            &p,
            &set,
        );
        assert_eq!(got.unwrap(), None);
        assert!(rec.detected.is_empty() && rec.decoded.is_empty());
        let abort = std::sync::Arc::new(AtomicBool::new(false));
        let mut rec = FakeRec {
            scripts: vec![Script {
                abort_during: true,
                ..said("uk", 0.9, " A.")
            }],
            abort: Some(abort.clone()),
            ..FakeRec::default()
        };
        let got = preview(
            &speech,
            0,
            0,
            &Carry::default(),
            &mut FakeVad,
            &mut rec,
            &p,
            &abort,
        );
        assert_eq!(got.unwrap(), None);
    }

    #[test]
    fn a_preview_drops_stock_phrases() {
        let mut rec = FakeRec {
            scripts: vec![Script {
                segments: vec![" Продолжение следует..."],
                ..Script::default()
            }],
            ..FakeRec::default()
        };
        let speech = audio(&[(1_500, Some(0)), (600, None)]);
        let got = drafted(&speech, 0, &mut rec, &policy(&["ru"]));
        assert_eq!(
            got,
            Some(Draft {
                speech_to: 1_500 * MS,
                silence: 600 * MS,
                text: None
            }),
            "nothing left to show"
        );
    }

    #[test]
    fn a_preview_decodes_its_speech_only_up_to_the_end_of_it_and_a_pad() {
        let scripts = vec![said("uk", 0.9, " A.")];
        let p = policy(&["uk"]);
        // The span with 100 ms or no silence after it may still run: decoded, but not done.
        for (silence_after, decoded_ms, speech_to) in
            [(3_000, 1_700, 1_800), (100, 1_600, 300), (0, 1_500, 300)]
        {
            let mut rec = FakeRec {
                scripts: scripts.clone(),
                ..FakeRec::default()
            };
            let parts = [(300, None), (1_500, Some(0)), (silence_after, None)];
            let got = drafted(&audio(&parts), 0, &mut rec, &p);
            assert_eq!(
                got,
                Some(Draft {
                    speech_to: speech_to * MS,
                    silence: silence_after * MS,
                    text: Some("A.".into())
                }),
                "{silence_after}"
            );
            assert_eq!(rec.lens, [(decoded_ms * MS) as usize], "{silence_after}");
        }
        assert_eq!(DRAFT_PAD, 200 * MS);
    }

    #[test]
    fn a_preview_decodes_again_only_for_new_speech() {
        let p = policy(&["uk"]);
        let run = |parts: &[(u32, Option<u32>)], after_ms: u32, offset: u32| {
            let mut rec = FakeRec {
                scripts: vec![said("uk", 0.9, " A.")],
                ..FakeRec::default()
            };
            let no = AtomicBool::new(false);
            let (a, carry) = (audio(parts), Carry::default());
            let got = preview(
                &a,
                offset,
                after_ms * MS,
                &carry,
                &mut FakeVad,
                &mut rec,
                &p,
                &no,
            );
            (got.unwrap().map(|d| d.speech_to), rec.decoded.len())
        };
        let grew_silent = [(1_500, Some(0)), (3_000, None)];
        assert_eq!(
            run(&grew_silent, 0, 0),
            (Some(1_500 * MS), 1),
            "none stands"
        );
        assert_eq!(run(&grew_silent, 1_500, 0), (None, 0), "only silence since");
        assert_eq!(run(&grew_silent, 1_300, 0), (None, 0), "detector jitter");
        let spoke_on = |ms: u32| [(1_500 + ms, Some(0)), (1_000, None)];
        assert_eq!(
            run(&spoke_on(250), 1_500, 0),
            (Some(1_750 * MS), 1),
            "exactly NEW_SPEECH"
        );
        assert_eq!(run(&spoke_on(249), 1_500, 0), (None, 0));
        assert_eq!(NEW_SPEECH, 250 * MS);
        // `after` is absolute: the audio starting 10 s into the dictation.
        let at = 10_000 * MS;
        assert_eq!(run(&grew_silent, 11_500, at), (None, 0));
        assert_eq!(run(&grew_silent, 11_000, at), (Some(at + 1_500 * MS), 1));
        assert_eq!(
            run(&grew_silent, 5_000, at),
            (Some(at + 1_500 * MS), 1),
            "before it"
        );
    }

    #[test]
    fn a_preview_of_invented_text_is_decoded_but_has_no_text() {
        let mut rec = FakeRec {
            scripts: vec![Script {
                confidence: Some((0.5, 0.02)),
                ..said("uk", 0.9, " of")
            }],
            ..FakeRec::default()
        };
        let speech = audio(&[(1_500, Some(0)), (600, None)]);
        let got = drafted(&speech, 0, &mut rec, &policy(&["uk"]));
        assert_eq!(
            got,
            Some(Draft {
                speech_to: 1_500 * MS,
                silence: 600 * MS,
                text: None
            })
        );
    }

    #[test]
    fn a_chunk_over_weak_speech_with_an_unlikely_token_is_not_reported() {
        let p = policy(&["ru"]);
        let chunk = |ms: u32, confidence| {
            let mut rec = FakeRec {
                scripts: vec![Script {
                    confidence,
                    ..said("ru", 0.9, " Спасибо.")
                }],
                ..FakeRec::default()
            };
            let a = audio(&[(500, None), (ms, Some(0)), (4_000, None)]);
            let got = once(&a, &mut rec, &p);
            assert_eq!(got.consumed as usize, a.len());
            assert_eq!(rec.decoded.len(), 1);
            got.chunks
                .iter()
                .map(|c| (c.text.clone(), c.dropped_stock))
                .collect::<Vec<_>>()
        };
        let said = vec![("Спасибо.".to_string(), false)];
        assert_eq!(chunk(600, Some((0.2, 0.6))), [], "invented on a false span");
        assert_eq!(chunk(999, Some((0.39, 0.6))), []);
        assert_eq!(
            chunk(1_000, Some((0.2, 0.6))),
            said,
            "a second of speech is heard"
        );
        assert_eq!(
            chunk(600, Some((0.4, 0.6))),
            said,
            "at the threshold it is said"
        );
        assert_eq!(chunk(600, None), said, "a short word said clearly");
    }
}
