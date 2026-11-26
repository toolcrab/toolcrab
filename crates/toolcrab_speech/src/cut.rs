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
/// Quiet after the last chunk of a growing window that makes it final: more than `MAX_MERGE_GAP`,
/// so later speech cannot merge with it, plus 500 ms for speech the VAD has not reported yet.
pub const SETTLE_TAIL: u32 = MAX_MERGE_GAP + SAMPLE_RATE / 2;

/// Cuts each span of `speech` at its inner pauses: runs of at least `PAUSE_FRAMES` frames whose
/// power is `QUIET_RATIO` under the loud level, the 90th percentile of frame power over all the
/// spans. Each cut keeps `PAD` of the pause on both sides. A pause touching a span's start or end
/// is not cut. `audio` is mono at `SAMPLE_RATE`; the spans index into it.
pub fn split_at_pauses(audio: &[f32], speech: &[Span]) -> Vec<Span> {
    let power: Vec<f32> = audio
        .as_chunks::<{ FRAME as usize }>()
        .0
        .iter()
        .map(|f| f.iter().map(|x| x * x).sum())
        .collect();
    let frames = |s: &Span| {
        let clamp = |x: u32| ((x / FRAME) as usize).min(power.len());
        clamp(s.start)..clamp(s.end)
    };
    let mut inside: Vec<f32> = speech
        .iter()
        .flat_map(|s| power[frames(s)].iter().copied())
        .collect();
    if inside.is_empty() {
        return speech.to_vec();
    }
    inside.sort_by(f32::total_cmp);
    let quiet = inside[inside.len() * 9 / 10] / QUIET_RATIO;

    let mut out = Vec::new();
    for s in speech {
        let (mut start, mut run) = (s.start, None);
        for i in frames(s) {
            if power[i] < quiet {
                run.get_or_insert(i);
            } else if let Some(r) = run.take() {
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
        out.push(Span { start, end: s.end });
    }
    out
}

/// Merges each piece shorter than `MIN_CHUNK` forward into the next one, the pause between
/// them included, and a short last piece backward into the one before. A merge across more than
/// `MAX_MERGE_GAP` of silence or to more than `MAX_CHUNK` is refused and the short piece stays as
/// it is.
pub fn merge_short(pieces: &[Span]) -> Vec<Span> {
    let joinable = |a: &Span, b: &Span| {
        b.start.saturating_sub(a.end) <= MAX_MERGE_GAP && b.end - a.start <= MAX_CHUNK
    };
    let mut out: Vec<Span> = Vec::new();
    for p in pieces {
        match out.last_mut() {
            Some(last) if len(last) < MIN_CHUNK && joinable(last, p) => last.end = p.end,
            _ => out.push(*p),
        }
    }
    if let [.., prev, last] = out[..]
        && len(&last) < MIN_CHUNK
        && joinable(&prev, &last)
    {
        out.pop();
        out.last_mut().expect("two pieces").end = last.end;
    }
    out
}

/// How many leading `chunks` of a window `window_len` samples long are final. Every chunk but the
/// last is; the last is when at least `quiet_tail` samples follow it inside the window, or when
/// `last` says the window will not grow.
pub fn settled(chunks: &[Span], window_len: u32, quiet_tail: u32, last: bool) -> usize {
    match chunks.last() {
        Some(c) if !last && window_len.saturating_sub(c.end) < quiet_tail => chunks.len() - 1,
        _ => chunks.len(),
    }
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
    fn settled_holds_back_a_last_chunk_running_to_the_window_end() {
        let chunks = [span(0, 3_000), span(4_000, 10_000)];
        assert_eq!(settled(&chunks, 10_000 * MS, 500 * MS, false), 1);
        assert_eq!(settled(&chunks, 10_000 * MS, 0, false), 2);
        assert_eq!(settled(&chunks[..1], 3_000 * MS, 500 * MS, false), 0);
    }

    #[test]
    fn settled_quiet_tail_boundary_is_inclusive() {
        let chunks = [span(0, 3_000), span(4_000, 8_000)];
        let tail = 2_000 * MS;
        assert_eq!(settled(&chunks, 8_000 * MS + tail - 1, tail, false), 1);
        assert_eq!(settled(&chunks, 8_000 * MS + tail, tail, false), 2);
        assert_eq!(settled(&chunks, 8_000 * MS + tail + 1, tail, false), 2);
    }

    #[test]
    fn settled_with_last_takes_all() {
        let chunks = [span(0, 3_000), span(4_000, 10_000)];
        assert_eq!(settled(&chunks, 10_000 * MS, SETTLE_TAIL, true), 2);
        assert_eq!(settled(&chunks[..1], 3_000 * MS, SETTLE_TAIL, true), 1);
    }

    #[test]
    fn settled_of_no_chunks_is_zero() {
        assert_eq!(settled(&[], 10_000 * MS, SETTLE_TAIL, false), 0);
        assert_eq!(settled(&[], 0, SETTLE_TAIL, true), 0);
    }

    #[test]
    fn settled_tolerates_a_chunk_past_the_window_end() {
        assert_eq!(
            settled(&[span(0, 6_000)], 5_000 * MS, SETTLE_TAIL, false),
            0
        );
    }

    #[test]
    fn settle_tail_is_past_the_merge_gap() {
        let tail = settled(
            &[span(0, 1_000)],
            1_000 * MS + SETTLE_TAIL,
            SETTLE_TAIL,
            false,
        );
        assert_eq!(tail, 1);
        let next = Span {
            start: 1_000 * MS + SETTLE_TAIL,
            end: 1_000 * MS + SETTLE_TAIL + 500 * MS,
        };
        assert_eq!(merge_short(&[span(0, 1_000), next]).len(), 2);
    }

    #[test]
    fn split_then_merge_joins_a_short_head() {
        let audio = tone(8_000, 0.3, &[(1_000, 500)]);
        let pieces = split(&audio, &[span(0, 8_000)]);
        assert_eq!(pieces, [span(0, 1_100), span(1_400, 8_000)]);
        assert_eq!(merge_short(&pieces), [span(0, 8_000)]);
    }
}
