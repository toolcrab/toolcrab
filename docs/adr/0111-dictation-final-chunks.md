# 0111. A chunk of a growing dictation is final when no later audio can change it

- Status: Accepted
- Date: 2026-12-28

## Context

A dictation is decoded while it still records ([0079](0079-dictation-live-decoding.md)). Its window
grows, and `final_chunks` cuts it again and again. A chunk that was given out as final is not taken
back. So the repeated cuts must give the same chunks as one cut of the whole recording.

Later audio can change a chunk near the window end in three ways:

- The voice detector may still move the end of a speech span.
- A chunk shorter than `MIN_CHUNK` (2 s) merges forward into the next piece.
- A short last piece merges backward into the chunk before it.

A merge happens only across at most `MAX_MERGE_GAP` (2 s) of silence.

## Decision

**Which pieces count.** Two kinds of pieces are settled:

- the pieces of each span that ends at least `SPAN_SETTLE` (1 s) before the window end;
- the pieces of the first later span, except its last one. A cut at a pause depends only on the
  audio up to the end of that pause, so later audio does not move it.

**The horizon.** No later piece starts before the horizon. It is the start of the last piece of the
first later span, but at most `SPAN_SETTLE` before the window end. With no later span it is
`SPAN_SETTLE` before the window end.

**A long later piece.** The last piece of the first later span is long when it is sure to reach
`MIN_CHUNK`. Its length is counted to its last frame that is not quiet, and at most to
`RUNNING_TAIL` (500 ms) before the window end, because the span may still end there. A long piece
never becomes a short last piece, so it does not merge backward.

**What is held.** The settled pieces are merged forward. Every chunk before the last two is final.
The first rule that fits decides about the last two:

| Case | Final |
| --- | --- |
| The horizon is more than `MAX_MERGE_GAP` after the last chunk | All chunks |
| The later piece is long, and the last chunk is not short | All chunks |
| The later piece is long, and the last chunk is short | All but the last: it may merge forward |
| The last chunk cannot merge backward | All but the last: it may merge with a later piece |
| The last chunk is short and can merge backward | All but the last two: they may become one |

**The end of the recording.** With `last` every chunk is final. A short last piece merges backward
only when it ends within `LAST_MERGE_WITHIN` of the window end. That limit is `SPAN_SETTLE` +
`MAX_MERGE_GAP` (3 s), so it agrees with the first case of the table.

## Consequences

- Text that was decoded early never has to be corrected because of a new cut.
- A chunk waits until the audio after it settles its fate. A chunk with only silence after it is
  final a little more than 3 s after its end.
- `SPAN_SETTLE`, `RUNNING_TAIL`, `MAX_MERGE_GAP` and `LAST_MERGE_WITHIN` depend on each other. A
  change of one needs a look at all of them.
- The equality needs a voice detector that no longer changes a span once `SPAN_SETTLE` of audio
  follows it. The tests use a model of such a detector, not Silero itself.

## Code

- `toolcrab_speech/src/cut.rs`: `final_chunks`, `span_pieces`, `merge_forward`, `backward`,
  `merge_short_until`, `SPAN_SETTLE`, `RUNNING_TAIL`, `MAX_MERGE_GAP`, `LAST_MERGE_WITHIN`. The test
  helper `grow` compares the repeated cuts with one cut of the whole. Tests
  `many_short_bursts_cut_the_same_growing_or_whole`,
  `the_last_chunk_is_final_past_the_merge_gap_after_the_horizon`,
  `a_short_last_chunk_holds_the_one_before_it_only_for_three_seconds`,
  `a_long_running_span_frees_the_chunks_before_it`,
  `pieces_before_a_pause_in_a_running_span_are_final_once_the_rest_is_long`.
