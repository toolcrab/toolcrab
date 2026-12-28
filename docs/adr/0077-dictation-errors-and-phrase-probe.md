# 0077. Where dictation errors show, and when a phrase probe may record

- Status: Accepted
- Date: 2026-12-28

## Context

The dictation service publishes a snapshot that the views follow. A probe is a short recording in
Settings that listens for a voice phrase. It uses the same microphone and worker as a dictation.

## Decision

Errors:

- The phrase recorder drops the result of `probe_start`. A refusal of the service stands in its
  snapshot.
- A failed dictation gives a notice without the error tone. Its attention item already marks the
  island.

Probe:

- The job of a cancelled probe may still run. It does not block a new probe, while any other job
  does.
- `probe_open` checks for the model before the queue. Without the model nothing in the queue runs,
  so the answer is "no model" and not "busy".
- Opening the microphone hushes the voice that sounds, as the microphone would hear it. A voice
  that starts later is not refused.

## Consequences

- A new refusal must be put in the snapshot, or the phrase recorder shows nothing.
- A voice started during a probe can be heard in its recording.

## Code

- `crates/toolcrab_dictation/src/ui/phrase.rs`: `ProbeSource::start`.
- `crates/toolcrab_dictation_service/src/lib.rs`: `Controller::probe_open`, `Controller::failed`.
