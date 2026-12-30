# 0079. Decoding a dictation while it still records

- Status: Accepted
- Date: 2026-12-28

## Context

The dictation controller is one thread that owns all dictations. While a recording runs, a live job
on the worker already decodes finished chunks, and short drafts decode the unfinished speech for
the preview and for voice commands. Reports come back later, when the recording may have stopped,
been cancelled or started again as a continuation. The threads are listed in [ARCHITECTURE.md,
section 8](../../ARCHITECTURE.md#8-dictation-speech-and-text-models).

## Decision

Controller loop:

- `RecEvent::Flushed` only wakes the loop, so that `live_job` runs as soon as the new audio can be
  read. It sets `dirty` to false.
- The call-mode check of the microphone runs on a thread of its own. When a newer ask came in the
  meantime, the answer is dropped; the newer ask has its own ring and is checked next.

Live jobs:

- At a stop with a live job running, the dictation goes to Transcribing at once. The job appends
  its chunks, and only that state takes them.
- Chunk and progress reports of a job that was given up are ignored: a cancelled continuation may
  already record again under the same id.
- When a full window has no pause, it is decoded again as final. Otherwise it would never settle.
- In `dispatch` with the model missing, the queue holds only dictations stopped during a live job
  that has ended. `rewait` took out the rest.
- A dictation gives one language hint. After it `carry.listen` is off, so a dismissed hint does not
  come back with the rest of the speech.

Drafts:

- A stop aborts the draft that runs. The final decode covers what the draft would have shown, and
  the stop must not wait for it.
- A draft whose stop flag was set before it began is skipped and does not count as a slow draft.
- A chunk report clears the draft shown, so the remaining words are drafted again.

Voice commands:

- A command counts only after a long enough pause. Until then the speech is not marked as decoded,
  so the same speech is drafted again.
- A draft only ends the recording (a Stop) or closes the chunk at the command. The final chunk
  stays what runs the command and gives the text.
- A cut (`Recording::cut_at`) makes the job final up to `to`, but the recording goes on. The job is
  therefore not the last one of the dictation.

## Consequences

- Every report handler must check that the job it belongs to is still the current one.
- A draft must never change the text or run a command other than Stop; the final decode would do it
  a second time.
- A window without a pause is decoded twice.

## Code

- `crates/toolcrab_dictation_service/src/lib.rs`: `Controller::handle`, `Controller::end_with`,
  `Controller::send_job`, `Controller::dispatch`, `Controller::drafted`, `Controller::report`.
- `crates/toolcrab_dictation_service/src/worker.rs`: `transcribe`.
- `crates/toolcrab_dictation_service/src/call_mode.rs`: `AskedAside::new`.
