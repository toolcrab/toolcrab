# 0098. Fades, trims and stops of played speech

- Status: Accepted
- Date: 2026-12-28

## Context

The speech player plays units of synthesized speech one after another. A cut in the middle of a
sound clicks, and takes come with silence, breaths and drift around the speech. The bundled voice
samples are Ogg streams, whose decoder returns whole blocks. The arbiter lets one voice sound at a
time.

## Decision

Fades:

- Every unit carries its own fade at its start and end. A flush sets an extra ramp only when
  playback goes on inside a unit's sound.
- A ramp left from a flush belongs to that unit. It is dropped in the pause, so that it does not
  touch what follows.

Trims, each pinned by a test built from a real take:

- A quiet breath a long silence away from the speech is dropped with that silence. The take had
  1.34 s of silence, then a 340 ms breath.
- A drift below hearing counts as silence. The `ru-f3` take had 100 ms of silence, then 460 ms of a
  drift of a few hertz at 3-6 % of full scale, then speech. A rule on the peak alone (2 % of the
  peak is speech) takes that drift for speech.

Samples:

- The decoded sample is cut to the granule position of the last Ogg page. That is the stream's
  length; what comes after it is padding of the last block.

Stops:

- `Floor::drop` stops the sound and releases the floor, and does not wait. The stop of a sound may
  drop its floor on its own thread.

## Consequences

- The numbers in the two trim tests are measurements. Do not round or simplify them.
- A wait added to `Floor::drop` can block a thread on itself.

## Code

- `crates/toolcrab_speech/src/speech_player.rs`: `Inner::render`, `Inner::flush`.
- `crates/toolcrab_speech/src/speech_player/tests.rs`:
  `the_trim_drops_a_quiet_breath_a_long_silence_away_and_the_silence_with_it`,
  `the_trim_takes_a_drift_below_hearing_for_silence`.
- `crates/toolcrab_speech/src/arbiter.rs`: `Floor::drop`.
- `crates/toolcrab_read_aloud_service/src/samples.rs`: `decode_stream`.
