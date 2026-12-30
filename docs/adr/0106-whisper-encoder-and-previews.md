# 0106. Whisper reuses an encoder pass and bounds its previews

- Status: Accepted
- Date: 2026-12-28

## Context

Whisper runs its encoder both to detect the language and to decode. A decode can skip the encoder
when the detection just before it encoded the same input. Live previews run with a shortened audio
context, and with it the decoder now and then loops on a phrase.

## Decision

Encoder reuse:

- `transcribe_window` detects the languages of the chunks from last to first. The first decode then
  follows the detection of its own audio.
- With one fixed language, the detection that only serves the language hint runs right before the
  decode of the same audio. Its error only costs the hint, never the text.
- `Whisper::detect` pads the audio as the decode does, so that both build the same encoder input.

Previews (a short context):

- A preview is limited to a single segment and to the number of tokens the audio can hold.
- A preview suppresses non-speech tokens. Quotes, dashes and brackets are what a draft of noise
  loops on.

## Consequences

- The order of detection and decode is part of the speed. A change of the order, or of the padding
  on one side only, brings the second encoder pass back without any error.
- The preview limits do not apply to a decode with the full context.

## Code

- `crates/toolcrab_speech/src/pipeline.rs`: `transcribe_window`.
- `crates/toolcrab_speech/src/whisper.rs`: `Whisper::detect`, `Whisper::full`.
