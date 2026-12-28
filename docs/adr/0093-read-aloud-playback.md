# 0093. How a reading starts, seeks and shares the voice model

- Status: Accepted
- Date: 2026-12-28

## Context

A reading voices units on one thread while a player plays them, and controls (pause, seek,
previous, repeat) run on another thread. The voice model has other users. The arbiter can take the
floor from a reading at any time, even while it is being granted.

A start that is too early makes playback run dry before the next unit is voiced. Measured cases:

| Case | Numbers |
| --- | --- |
| Playback ran dry | 1.12 s of speech voiced in 2.3 s, the next unit is 3.9 s long |
| A start that need not wait (16 steps) | a 1.68 s clause voiced in 0.58 s, 1.4 s of it heard; the rest of its sentence, 4.52 s, took 0.78 s. Judged by its share of the length alone, the rest would be expected to take 1.56 s, more than the 1.4 s ready, so the start would wait. |

## Decision

Start:

- Playback waits while the speech that is ready would end before the next unit is voiced.
  It waits for one more unit at most (`MAX_HELD`).
- The pace of the voicing is measured on the raw clip length, as `next` is. The speech that is
  ready is measured on what is heard, after the trim.
- The estimate must not judge a unit by its share of the length alone, or a short first clause
  waits for the rest of its sentence.

Seek:

- Previous and Repeat clear the seek target. They go by the unit the player plays, and the player
  tells which one that is.
- Only the latest seek moves the player. Queued seeks share one `jump`: the first to run takes it,
  the others do nothing.
- When a new clip clears the player after a seek outside the held units, that clear is the seek's
  move. `Job::push` drops `jump`, so that `play_control` does not jump again.

Holding and ending:

- The reading gives the model back as soon as every unit is voiced, as the player keeps them all. A
  seek out of the units it holds takes the model again.
- `take_floor` marks the grant once the player started. A drop before that mark means that the
  floor was taken away, and the job is marked as taken.
- A clock set back restarts the measured pause; it does not stretch the pause limit.
- A reading refused because a dictation records plays no cue: the dictation's own sound covers it,
  and a cue does not sound while one records.

## Consequences

- The two start tests hold the measured numbers. A change of the rule must keep both cases right.
- After a clock step back, a paused reading can stay longer than the limit in total.
- A new control must say what it does to the target, `jump` and `stale`.

## Code

- `crates/toolcrab_read_aloud_service/src/read.rs`: `ReadError::cue`, `Job::control`,
  `Job::play_control`, `Job::push`, `Job::wait`, `VoiceModel::read_out`, `VoiceModel::take_floor`.
- `crates/toolcrab_read_aloud_service/src/read/tests/start.rs`:
  `the_start_waits_while_the_speech_ready_would_end_before_the_next_unit`,
  `a_short_first_clause_starts_without_the_rest_of_its_sentence`.
