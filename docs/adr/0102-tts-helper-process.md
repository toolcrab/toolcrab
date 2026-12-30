# 0102. Working with the text-to-speech helper process

- Status: Accepted
- Date: 2026-12-28

## Context

The speech engine runs in a separate program, `toolcrab-tts`. The app finds it, waits until it is
ready, sends it units and reads frames from its stdout on another thread. It also writes the voice
files that the helper reads. The helper's crate builds the engine with CMake.

## Decision

- The limits in `engine.rs` (such as `MAX_TEXT_CHARS`) mirror the "Limits" in the helper's crate
  docs, so that a request over a limit fails in the app without a round trip.
- `find_helper` makes the helper's path absolute. With a bare name `Command::new` would search
  `PATH` and not the folder that was checked.
- `ProcessLoaded::ready` passes the timeout to `recv_timeout` directly, which waits without a
  deadline when the timeout overflows `Instant`.
- Before a unit is sent to a helper already seen dead, `speak` waits a short grace time: the reader
  of its stdout may not have reached the end yet.
- When a voice file cannot be renamed into place, the write still succeeds if the target already
  holds the right bytes. Another writer may have put them there, and Windows refuses to rename over
  an open file.
- The helper's build script does not set `GGML_MAX_NAME`. The engine's own `CMakeLists` sets it to
  128 for the engine and its ggml.

## Consequences

- A limit changed in the helper must change in `engine.rs` in the same commit. Nothing at run time
  compares the two lists.
- An update of the engine must keep `GGML_MAX_NAME` in its CMake file.

## Code

- `crates/toolcrab_tts/src/engine.rs`: `MAX_TEXT_CHARS` and the limits after it.
- `crates/toolcrab_tts/src/process.rs`: `find_helper`, `ProcessLoaded::ready`,
  `ProcessLoaded::speak`.
- `crates/toolcrab_tts/src/voices.rs`: `Voice::write_to`.
- `crates/toolcrab_tts_helper/build.rs`: `main`.
