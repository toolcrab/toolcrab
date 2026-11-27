//! Splits speech into chunks at pauses and merges short pieces.

use crate::{SAMPLE_RATE, Span};

/// Samples in one energy frame: 20 ms.
pub const FRAME: u32 = SAMPLE_RATE / 50;
/// Quiet frames in a row that make a pause: 20 frames, 400 ms.
pub const PAUSE_FRAMES: u32 = 20;
/// A frame is quiet when its power is under the loud level divided by this: 20 dB.
pub const QUIET_RATIO: f32 = 100.0;
/// Audio of the pause kept on each side of a cut: 100 ms.
pub const PAD: u32 = SAMPLE_RATE / 10;
/// A piece shorter than this is merged with a neighbour: 2 s.
pub const MIN_CHUNK: u32 = 2 * SAMPLE_RATE;
/// A merge that would make a chunk longer than this is refused: 30 s.
pub const MAX_CHUNK: u32 = 30 * SAMPLE_RATE;
/// A merge across a longer silence than this is refused: 2 s. Our choice, not measured.
pub const MAX_MERGE_GAP: u32 = 2 * SAMPLE_RATE;

/// Audio after a VAD span that makes it final in a growing window (1 s): Silero closes a span
/// after 500 ms of silence and reports a span only once it is `whisper::VAD_MIN_SPEECH_MS` long.
pub const SPAN_SETTLE: u32 = SAMPLE_RATE;
/// A span running at the window end ends at most this long before it (500 ms): Silero's
/// minimum silence.
pub const RUNNING_TAIL: u32 = SAMPLE_RATE / 2;

/// Cuts each span of `speech` at its inner pauses: runs of at least `PAUSE_FRAMES` frames whose
/// power is `QUIET_RATIO` under the loud level of the span so far, the 90th percentile of its
/// frame power up to the frame before. Each cut keeps `PAD` of the pause on both sides. A pause
/// touching a span's start or end is not cut. `audio` is mono at `SAMPLE_RATE`; the spans index
/// into it.
pub fn split_at_pauses(audio: &[f32], speech: &[Span]) -> Vec<Span> {
    let power = frame_power(audio);
    speech
        .iter()
        .flat_map(|s| span_pieces(&power, s).0)
        .collect()
}

fn frame_power(audio: &[f32]) -> Vec<f32> {
    audio
        .as_chunks::<{ FRAME as usize }>()
        .0
        .iter()
        .map(|f| f.iter().map(|x| x * x).sum())
        .collect()
}

/// The pieces of span `s`, and the end of its last frame that is not quiet: a later cut of the
/// last piece cannot come before it. Each cut depends only on the frames up to its pause end.
fn span_pieces(power: &[f32], s: &Span) -> (Vec<Span>, u32) {
    let clamp = |x: u32| ((x / FRAME) as usize).min(power.len());
    let (mut out, mut start, mut run) = (Vec::new(), s.start, None);
    let mut seen: Vec<f32> = Vec::new();
    let mut loud_end = s.start;
    let first = clamp(s.start);
    for (i, &p) in power.iter().enumerate().take(clamp(s.end)).skip(first) {
        let loud = seen.get(seen.len() * 9 / 10).copied().unwrap_or(0.0);
        if p < loud / QUIET_RATIO {
            run.get_or_insert(i);
        } else {
            loud_end = (i as u32 + 1) * FRAME;
            if let Some(r) = run.take() {
                let (a, b) = (r as u32 * FRAME, i as u32 * FRAME);
                if (i - r) as u32 >= PAUSE_FRAMES && a > start + PAD {
                    out.push(Span {
                        start,
                        end: a + PAD,
                    });
                    start = b - PAD;
                }
            }
        }
        seen.insert(seen.partition_point(|&x| x < p), p);
    }
    out.push(Span { start, end: s.end });
    (out, loud_end)
}

/// Merges each piece shorter than `MIN_CHUNK` forward into the next one, the pause between
/// them included, and a short last piece backward into the one before. A merge across more than
/// `MAX_MERGE_GAP` of silence or to more than `MAX_CHUNK` is refused and the short piece stays as
/// it is.
pub fn merge_short(pieces: &[Span]) -> Vec<Span> {
    merge_short_until(pieces, pieces.last().map_or(0, |p| p.end))
}

/// A short last piece that ends more than this before the audio does stays a chunk of its own
/// (`SPAN_SETTLE` + `MAX_MERGE_GAP`, 3 s): in a growing window its merge would hold the chunk
/// before it as long as the silence after it lasts.
pub const LAST_MERGE_WITHIN: u32 = SPAN_SETTLE + MAX_MERGE_GAP;

/// `merge_short` of the `pieces` of audio `len` samples long: the short last piece merges
/// backward only within `LAST_MERGE_WITHIN` of the end.
fn merge_short_until(pieces: &[Span], len: u32) -> Vec<Span> {
    let mut out = merge_forward(pieces);
    let near_end = out
        .last()
        .is_some_and(|p| len.saturating_sub(p.end) <= LAST_MERGE_WITHIN);
    if near_end && backward(&out, out.len().wrapping_sub(1)) {
        let last = out.pop().expect("two pieces");
        out.last_mut().expect("two pieces").end = last.end;
    }
    out
}

/// The chunks of a window that are final, and the window sample before which no later chunk
/// can start. With `last` the window does not grow: every chunk of `merge_short` is final, the
/// window's end deciding a short last piece (`LAST_MERGE_WITHIN`).
///
/// Otherwise a chunk is final when no audio after the window can change it, so that cutting a
/// growing window again and again gives the chunks of one cut of the whole: only the spans that
/// end `SPAN_SETTLE` before the window end count, later pieces start at the horizon (the first
/// later span, at most `SPAN_SETTLE` before the end), and a chunk is held while a later piece
/// could still merge into it: forward within `MAX_MERGE_GAP` of the horizon, or backward as a
/// short last piece. A later span already `MIN_CHUNK` long ends that last case: it never
/// becomes a short last piece; so does a horizon `MAX_MERGE_GAP` past the short piece.
pub fn final_chunks(audio: &[f32], speech: &[Span], last: bool) -> (Vec<Span>, u32) {
    let len = u32::try_from(audio.len()).unwrap_or(u32::MAX);
    if last {
        return (merge_short_until(&split_at_pauses(audio, speech), len), len);
    }
    let closed = speech
        .iter()
        .take_while(|s| s.end.saturating_add(SPAN_SETTLE) <= len)
        .count();
    let power = frame_power(audio);
    let mut pieces: Vec<Span> = speech[..closed]
        .iter()
        .flat_map(|s| span_pieces(&power, s).0)
        .collect();
    let settled = len.saturating_sub(SPAN_SETTLE);
    let (horizon, solid) = match speech.get(closed) {
        Some(s) => {
            let (mut open, loud_end) = span_pieces(&power, s);
            let last = open.pop().expect("a span has a piece");
            pieces.extend(open);
            // The last piece will end after this; long enough, it is a chunk of its own after the
            // final ones.
            let ends_after = loud_end.min(len.saturating_sub(RUNNING_TAIL));
            (
                last.start.min(settled),
                last.start + MIN_CHUNK <= ends_after,
            )
        }
        None => (settled, false),
    };
    let mut out = merge_forward(&pieces);
    let keep = match out.len() {
        0 => 0,
        n if horizon.saturating_sub(out[n - 1].end) > MAX_MERGE_GAP => n,
        n if solid && self::len(&out[n - 1]) >= MIN_CHUNK => n,
        n if solid || !backward(&out, n - 1) => n - 1,
        n => n - 2,
    };
    let next = match out.get(keep.wrapping_sub(1)) {
        _ if keep == out.len() => horizon.max(out.last().map_or(0, |c| c.end)),
        Some(c) => c.end,
        None => 0,
    };
    out.truncate(keep);
    (out, next)
}

fn merge_forward(pieces: &[Span]) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for p in pieces {
        match out.last_mut() {
            Some(last) if len(last) < MIN_CHUNK && joinable(last, p) => last.end = p.end,
            _ => out.push(*p),
        }
    }
    out
}

/// Piece `i` of `out` is short and may join the one before it.
fn backward(out: &[Span], i: usize) -> bool {
    i > 0 && i < out.len() && len(&out[i]) < MIN_CHUNK && joinable(&out[i - 1], &out[i])
}

fn joinable(a: &Span, b: &Span) -> bool {
    b.start.saturating_sub(a.end) <= MAX_MERGE_GAP && b.end - a.start <= MAX_CHUNK
}

fn len(s: &Span) -> u32 {
    s.end - s.start
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u32 = SAMPLE_RATE / 1000;

    fn span(start_ms: u32, end_ms: u32) -> Span {
        Span {
            start: start_ms * MS,
            end: end_ms * MS,
        }
    }

    /// A 440 Hz tone of `amp` and `ms` long, near-silent (−50 dB) in the `gaps` (start, length).
    fn tone(ms: u32, amp: f32, gaps: &[(u32, u32)]) -> Vec<f32> {
        (0..ms * MS)
            .map(|i| {
                let in_gap = gaps.iter().any(|&(s, l)| i >= s * MS && i < (s + l) * MS);
                let gain = if in_gap { amp / 300.0 } else { amp };
                let t = i as f32 / SAMPLE_RATE as f32;
                gain * (t * 440.0 * std::f32::consts::TAU).sin()
            })
            .collect()
    }

    fn split(audio: &[f32], speech: &[Span]) -> Vec<Span> {
        split_at_pauses(audio, speech)
    }

    #[test]
    fn spike_case_respects_the_minimum_pause() {
        let audio = tone(10_000, 0.3, &[(2_000, 380), (5_000, 400), (8_000, 1_000)]);
        let got = split(&audio, &[span(0, 10_000)]);
        assert_eq!(
            got,
            [span(0, 5_100), span(5_300, 8_100), span(8_900, 10_000)]
        );
    }

    #[test]
    fn pause_length_boundary_is_twenty_frames() {
        let cut_at = |pause| split(&tone(6_000, 0.3, &[(3_000, pause)]), &[span(0, 6_000)]);
        assert_eq!(cut_at(380), [span(0, 6_000)]);
        assert_eq!(cut_at(399), [span(0, 6_000)]);
        assert_eq!(cut_at(400), [span(0, 3_100), span(3_300, 6_000)]);
        assert_eq!(cut_at(420), [span(0, 3_100), span(3_320, 6_000)]);
    }

    #[test]
    fn a_pause_off_the_frame_grid_needs_twenty_whole_quiet_frames() {
        let audio = tone(6_000, 0.3, &[(3_010, 400)]);
        assert_eq!(split(&audio, &[span(0, 6_000)]), [span(0, 6_000)]);
        let audio = tone(6_000, 0.3, &[(3_010, 420)]);
        assert_eq!(
            split(&audio, &[span(0, 6_000)]),
            [span(0, 3_120), span(3_320, 6_000)]
        );
    }

    #[test]
    fn edge_pauses_and_other_spans_are_ignored() {
        let audio = tone(10_000, 0.3, &[(0, 1_000), (4_000, 1_000), (9_000, 1_000)]);
        let speech = [span(0, 3_000), span(6_000, 10_000)];
        assert_eq!(split(&audio, &speech), speech);
    }

    #[test]
    fn pause_at_the_very_start_or_end_is_not_cut() {
        let audio = tone(6_000, 0.3, &[(0, 1_000), (5_000, 1_000)]);
        assert_eq!(split(&audio, &[span(0, 6_000)]), [span(0, 6_000)]);
    }

    #[test]
    fn a_pause_too_close_to_the_span_start_is_not_cut() {
        let audio = tone(6_000, 0.3, &[(100, 500)]);
        assert_eq!(split(&audio, &[span(0, 6_000)]), [span(0, 6_000)]);
        let audio = tone(6_000, 0.3, &[(120, 500)]);
        assert_eq!(
            split(&audio, &[span(0, 6_000)]),
            [span(0, 220), span(520, 6_000)]
        );
    }

    #[test]
    fn several_pauses_give_several_cuts_with_padding_inside_each_pause() {
        let audio = tone(9_000, 0.3, &[(2_000, 600), (5_000, 1_000)]);
        let got = split(&audio, &[span(0, 9_000)]);
        assert_eq!(
            got,
            [span(0, 2_100), span(2_500, 5_100), span(5_900, 9_000)]
        );
        assert!(got.windows(2).all(|w| w[0].end < w[1].start));
    }

    #[test]
    fn loud_and_quiet_copies_cut_the_same() {
        let gaps = [(2_000, 500), (6_000, 450)];
        let speech = [span(0, 9_000)];
        let loud = split(&tone(9_000, 0.5, &gaps), &speech);
        let quiet = split(&tone(9_000, 0.05, &gaps), &speech);
        assert_eq!(loud, quiet);
        assert_eq!(loud.len(), 3);
    }

    #[test]
    fn one_span_with_no_pause_stays_whole() {
        let audio = tone(5_000, 0.3, &[]);
        assert_eq!(split(&audio, &[span(500, 4_500)]), [span(500, 4_500)]);
    }

    #[test]
    fn a_span_of_pure_silence_is_not_cut() {
        let audio = vec![0.0; 5 * SAMPLE_RATE as usize];
        assert_eq!(split(&audio, &[span(0, 5_000)]), [span(0, 5_000)]);
    }

    #[test]
    fn empty_input_and_audio_shorter_than_a_frame() {
        assert!(split(&tone(10_000, 0.3, &[]), &[]).is_empty());
        assert_eq!(split(&[], &[span(0, 1_000)]), [span(0, 1_000)]);
        let short = vec![0.3; FRAME as usize - 1];
        assert_eq!(
            split(
                &short,
                &[Span {
                    start: 0,
                    end: FRAME - 1
                }]
            )
            .len(),
            1
        );
    }

    #[test]
    fn spans_past_the_audio_end_are_clamped() {
        let audio = tone(6_000, 0.3, &[(3_000, 500)]);
        assert_eq!(
            split(&audio, &[span(0, 9_000)]),
            [span(0, 3_100), span(3_400, 9_000)]
        );
    }

    #[test]
    fn short_piece_boundary_is_two_seconds() {
        let short = Span {
            start: 0,
            end: MIN_CHUNK - 160,
        };
        let exact = Span {
            start: 0,
            end: MIN_CHUNK,
        };
        let next = |s: Span| Span {
            start: s.end + 8_000,
            end: s.end + 8_000 + 5 * SAMPLE_RATE,
        };
        assert_eq!(
            merge_short(&[short, next(short)]),
            [Span {
                start: 0,
                end: next(short).end
            }]
        );
        assert_eq!(merge_short(&[exact, next(exact)]), [exact, next(exact)]);
    }

    #[test]
    fn short_pieces_merge_forward_and_chain() {
        let got = merge_short(&[
            span(0, 500),
            span(1_000, 1_500),
            span(2_000, 2_600),
            span(3_000, 8_000),
        ]);
        assert_eq!(got, [span(0, 2_600), span(3_000, 8_000)]);
        let got = merge_short(&[span(0, 1_000), span(1_500, 2_000), span(2_500, 8_000)]);
        assert_eq!(got, [span(0, 2_000), span(2_500, 8_000)]);
    }

    #[test]
    fn the_last_short_piece_merges_backward() {
        let got = merge_short(&[span(0, 5_000), span(5_500, 9_000), span(9_500, 10_000)]);
        assert_eq!(got, [span(0, 5_000), span(5_500, 10_000)]);
    }

    #[test]
    fn a_merge_over_thirty_seconds_is_refused() {
        assert_eq!(
            merge_short(&[span(0, 1_000), span(1_500, 30_000)]),
            [span(0, 30_000)]
        );
        assert_eq!(
            merge_short(&[span(0, 1_000), span(1_500, 30_001)]),
            [span(0, 1_000), span(1_500, 30_001)]
        );
        assert_eq!(
            merge_short(&[span(0, 29_000), span(29_500, 30_001)]),
            [span(0, 29_000), span(29_500, 30_001)]
        );
        assert_eq!(
            merge_short(&[span(0, 29_000), span(29_500, 30_000)]),
            [span(0, 30_000)]
        );
    }

    #[test]
    fn a_merge_across_more_than_two_seconds_of_silence_is_refused() {
        let gap = |g: u32| merge_short(&[span(0, 1_000), span(1_000 + g, 6_000 + g)]);
        assert_eq!(gap(1_999), [span(0, 7_999)]);
        assert_eq!(gap(2_000), [span(0, 8_000)]);
        assert_eq!(gap(2_001), [span(0, 1_000), span(3_001, 8_001)]);
        let back = |g: u32| merge_short(&[span(0, 5_000), span(5_000 + g, 6_000 + g)]);
        assert_eq!(back(1_999), [span(0, 7_999)]);
        assert_eq!(back(2_000), [span(0, 8_000)]);
        assert_eq!(back(2_001), [span(0, 5_000), span(7_001, 8_001)]);
    }

    #[test]
    fn short_speech_before_a_long_silence_stays_alone() {
        let got = merge_short(&[span(0, 1_000), span(21_000, 26_000)]);
        assert_eq!(got, [span(0, 1_000), span(21_000, 26_000)]);
    }

    #[test]
    fn a_long_piece_is_not_split_and_a_lone_short_piece_stays() {
        assert_eq!(merge_short(&[span(0, 45_000)]), [span(0, 45_000)]);
        assert_eq!(merge_short(&[span(0, 500)]), [span(0, 500)]);
        assert!(merge_short(&[]).is_empty());
    }

    #[test]
    fn split_then_merge_joins_a_short_head() {
        let audio = tone(8_000, 0.3, &[(1_000, 500)]);
        let pieces = split(&audio, &[span(0, 8_000)]);
        assert_eq!(pieces, [span(0, 1_100), span(1_400, 8_000)]);
        assert_eq!(merge_short(&pieces), [span(0, 8_000)]);
    }
    #[test]
    fn a_loud_span_does_not_change_the_cuts_of_a_quiet_one() {
        let gaps = [(2_000, 500)];
        let mut audio = tone(5_000, 0.02, &gaps);
        let alone = split(&audio, &[span(0, 5_000)]);
        audio.extend(tone(5_000, 0.9, &[]));
        let both = split(&audio, &[span(0, 5_000), span(5_000, 10_000)]);
        assert_eq!(alone, [span(0, 2_100), span(2_400, 5_000)]);
        assert_eq!(both[..2], alone);
    }

    /// Speech of `amp` in `spans` (ms), near silence elsewhere and in `pauses` (start, length).
    fn speech(len_ms: u32, spans: &[(u32, u32, f32)], pauses: &[(u32, u32)]) -> Vec<f32> {
        (0..len_ms * MS)
            .map(|i| {
                let ms = i / MS;
                let amp = spans
                    .iter()
                    .find(|&&(s, e, _)| ms >= s && ms < e)
                    .map_or(0.0005, |&(_, _, a)| a);
                let quiet = pauses.iter().any(|&(s, l)| ms >= s && ms < s + l);
                let t = i as f32 / SAMPLE_RATE as f32;
                let gain = if quiet { amp / 300.0 } else { amp };
                gain * (t * 440.0 * std::f32::consts::TAU).sin()
            })
            .collect()
    }

    /// What a causal VAD reports over the first `t` samples when `truth` is its answer over the
    /// whole: a span once 400 ms of silence follow it, a running one cut at `t` once 350 ms long.
    fn vad_at(truth: &[Span], t: u32) -> Vec<Span> {
        truth
            .iter()
            .filter_map(|s| match s {
                s if s.end + 400 * MS <= t => Some(*s),
                s if s.start + 350 * MS < t => Some(Span {
                    start: s.start,
                    end: s.end.min(t),
                }),
                _ => None,
            })
            .collect()
    }

    /// Cuts the window growing by `step` samples, each time keeping the final chunks not taken
    /// yet, then the whole window as the last; checks every cut against one cut of the whole.
    fn grow(audio: &[f32], truth: &[Span], step: u32) -> Vec<Span> {
        let whole = final_chunks(audio, truth, true).0;
        let len = audio.len() as u32;
        let (mut got, mut from) = (Vec::new(), 0);
        let mut take = |chunks: Vec<Span>, from: &mut u32| {
            assert!(chunks.len() <= whole.len() && chunks[..] == whole[..chunks.len()]);
            for c in chunks {
                if c.end <= *from {
                    continue;
                }
                assert!(c.start >= *from, "{c:?} starts before {from}");
                *from = c.end;
                got.push(c);
            }
        };
        for t in (1..).map(|k| k * step).take_while(|&t| t < len) {
            let (chunks, next) = final_chunks(&audio[..t as usize], &vad_at(truth, t), false);
            take(chunks, &mut from);
            from = from.max(next);
        }
        take(final_chunks(audio, truth, true).0, &mut from);
        assert_eq!(got, whole);
        got
    }

    fn grow_all_steps(len_ms: u32, spans: &[(u32, u32, f32)], pauses: &[(u32, u32)]) -> usize {
        let audio = speech(len_ms, spans, pauses);
        let truth: Vec<Span> = spans.iter().map(|&(s, e, _)| span(s, e)).collect();
        let mut n = 0;
        for step_ms in [1_000, 500, 370, 1_730, 3_300] {
            n = grow(&audio, &truth, step_ms * MS).len();
        }
        n
    }

    #[test]
    fn one_long_speech_cuts_the_same_growing_or_whole() {
        assert_eq!(grow_all_steps(27_000, &[(500, 25_000, 0.3)], &[]), 1);
        let pauses = [(5_000, 600), (11_000, 450), (18_000, 2_500)];
        assert_eq!(grow_all_steps(27_000, &[(500, 25_000, 0.3)], &pauses), 4);
    }

    #[test]
    fn many_short_bursts_cut_the_same_growing_or_whole() {
        let spans = [
            (0, 500, 0.3),
            (1_000, 1_500, 0.1),
            (2_000, 2_600, 0.5),
            (3_000, 3_400, 0.3),
            (6_000, 6_500, 0.2),
            (9_000, 12_000, 0.3),
            (12_500, 13_000, 0.3),
            (20_000, 20_400, 0.3),
        ];
        assert!(grow_all_steps(24_000, &spans, &[]) >= 3);
    }

    #[test]
    fn a_pause_at_inside_or_outside_the_merge_gap_cuts_the_same() {
        for gap in [1_999, 2_000, 2_001, 2_300, 3_000, 3_001] {
            let spans = [
                (500, 1_500, 0.3),
                (1_500 + gap, 6_000 + gap, 0.3),
                (6_000 + 2 * gap, 7_000 + 2 * gap, 0.3),
            ];
            let n = grow_all_steps(8_000 + 3 * gap, &spans, &[]);
            assert_eq!(n, if gap <= 2_000 { 1 } else { 3 }, "gap {gap}");
        }
    }

    #[test]
    fn speech_running_to_the_window_end_cuts_the_same() {
        assert_eq!(
            grow_all_steps(12_000, &[(0, 4_000, 0.3), (5_000, 12_000, 0.3)], &[]),
            2
        );
        assert_eq!(
            grow_all_steps(9_000, &[(0, 9_000, 0.3)], &[(4_000, 500)]),
            2
        );
    }

    #[test]
    fn a_thirty_second_vad_split_cuts_the_same() {
        let spans = [
            (0, 30_000, 0.3),
            (30_300, 41_000, 0.3),
            (41_300, 42_000, 0.3),
        ];
        assert_eq!(grow_all_steps(43_000, &spans, &[]), 2);
    }

    #[test]
    fn trailing_silence_and_no_speech_cut_the_same() {
        assert_eq!(grow_all_steps(15_000, &[(1_000, 4_000, 0.3)], &[]), 1);
        assert_eq!(grow_all_steps(15_000, &[(1_000, 2_000, 0.3)], &[]), 1);
        assert_eq!(grow_all_steps(6_000, &[], &[]), 0);
        assert_eq!(grow(&[], &[], SAMPLE_RATE), []);
    }

    /// Constant speech in each span, no inner pause.
    fn finals(len_ms: u32, spans: &[(u32, u32)]) -> (Vec<Span>, u32) {
        let truth: Vec<Span> = spans.iter().map(|&(s, e)| span(s, e)).collect();
        final_chunks(&vec![0.3; (len_ms * MS) as usize], &truth, false)
    }

    #[test]
    fn a_span_is_final_from_one_second_before_the_window_end() {
        let at = |len| finals(len, &[(0, 3_000), (3_500, 6_000)]).0;
        assert_eq!(at(7_000), [span(0, 3_000)]);
        assert_eq!(at(6_000), [span(0, 3_000)], "the running span is 2 s long");
        assert_eq!(at(5_999), [], "the running span may still be short");
        assert_eq!(at(3_999), []);
        assert_eq!(at(4_000), []);
    }

    #[test]
    fn the_last_chunk_is_final_past_the_merge_gap_after_the_horizon() {
        let at = |len| finals(len, &[(0, 3_000)]);
        assert_eq!(at(6_000), (vec![], 0), "horizon 5 s: gap exactly 2 s");
        assert_eq!(
            finals(6_001, &[(0, 3_000)]),
            (vec![span(0, 3_000)], 5_001 * MS)
        );
        let open = |len, start| finals(len, &[(0, 3_000), (start, len)]);
        assert_eq!(
            open(6_999, 4_500),
            (vec![], 0),
            "a short running span 1.5 s after it"
        );
        assert_eq!(
            open(7_000, 4_500),
            (vec![span(0, 3_000)], 4_500 * MS),
            "a long one"
        );
        assert_eq!(open(7_000, 5_500), (vec![span(0, 3_000)], 5_500 * MS));
    }

    #[test]
    fn a_short_last_chunk_holds_the_one_before_it_only_for_three_seconds() {
        let after_short = |len| finals(len, &[(0, 3_000), (3_500, 4_500)]);
        assert_eq!(after_short(7_500), (vec![], 0), "it may still merge back");
        assert_eq!(
            after_short(7_501),
            (vec![span(0, 3_000), span(3_500, 4_500)], 6_501 * MS),
            "a lone sound after the words frees them"
        );
        assert_eq!(after_short(20_000).0, [span(0, 3_000), span(3_500, 4_500)]);
        let whole = |len_ms: u32| {
            let truth = [span(0, 3_000), span(3_500, 4_500)];
            final_chunks(&vec![0.3; (len_ms * MS) as usize], &truth, true).0
        };
        assert_eq!(
            whole(7_500),
            [span(0, 4_500)],
            "a stop within 3 s merges it"
        );
        assert_eq!(whole(7_501), [span(0, 3_000), span(3_500, 4_500)]);
        assert_eq!(
            merge_short(&[span(0, 3_000), span(3_500, 4_500)]),
            [span(0, 4_500)]
        );
        let (got, _) = finals(20_000, &[(0, 3_000), (6_000, 7_000)]);
        assert_eq!(got, [span(0, 3_000), span(6_000, 7_000)]);
        let three = |len| finals(len, &[(0, 3_000), (3_500, 6_000), (6_500, 7_000)]);
        assert_eq!(three(10_000), (vec![span(0, 3_000)], 3_000 * MS));
        assert_eq!(three(10_001).0.len(), 3);
    }

    #[test]
    fn a_long_running_span_frees_the_chunks_before_it() {
        let joined = |len| finals(len, &[(0, 3_000), (3_500, 4_500), (5_000, len)]).0;
        assert_eq!(
            joined(7_500),
            [span(0, 3_000)],
            "the short one joins the next"
        );
        assert_eq!(joined(7_499), []);
        let apart = |len| finals(len, &[(0, 3_000), (3_500, 4_500), (7_000, len)]).0;
        assert_eq!(apart(7_501), [span(0, 3_000), span(3_500, 4_500)]);
        assert_eq!(apart(7_500), [], "the short one may still merge back");
    }

    #[test]
    fn pieces_before_a_pause_in_a_running_span_are_final_once_the_rest_is_long() {
        let running =
            |ms, gaps: &[(u32, u32)]| final_chunks(&tone(ms, 0.3, gaps), &[span(0, ms)], false).0;
        assert_eq!(running(10_000, &[(3_000, 500)]), [span(0, 3_100)]);
        assert_eq!(
            running(5_899, &[(3_000, 500)]),
            [],
            "the rest may end at 5.4 s"
        );
        assert_eq!(running(5_900, &[(3_000, 500)]), [span(0, 3_100)]);
        let quiet_since = |at| running(6_000, &[(2_000, 500), (at, 6_000 - at)]);
        assert_eq!(quiet_since(5_000), [span(0, 2_100)]);
        assert_eq!(quiet_since(4_380), [], "a cut may still come at 4.38 s");
    }

    #[test]
    fn last_takes_every_chunk_and_the_whole_window() {
        let audio = vec![0.3; (10_000 * MS) as usize];
        let speech = [span(0, 3_000), span(3_500, 10_000)];
        assert_eq!(
            final_chunks(&audio, &speech, true),
            (speech.to_vec(), 10_000 * MS)
        );
        assert_eq!(final_chunks(&[], &[], true), (vec![], 0));
        assert_eq!(final_chunks(&[], &[], false), (vec![], 0));
    }
}
