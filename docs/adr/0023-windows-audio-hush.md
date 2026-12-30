# 0023. A changed session volume silences the boosted copy at once

- Status: Accepted
- Date: 2026-12-28

## Context

The copy of a boosted Windows app is captured after the app's session volume. When a session starts
or its volume is changed from outside, blocks may arrive captured at a volume Toolcrab does not
know, and would play at a wrong level. The session callbacks see the change first; the audio
worker, which corrects the volumes, comes later.

## Decision

- A session callback hushes the copies of its app at once, with atomics only. The copy stays
  silent until the worker has read the sessions and applied the volumes.
- With a hush pending and a boost running, the worker refreshes at once instead of waiting for the
  burst of notifications to end, because the app's copy is silent until that refresh.
- The flag `boosted` that the callbacks read is set early: a new session takes it from the
  published pids when it is found, before the worker holds it, so it hushes when it starts
  playing.
- `State::apply` sets the flag before it starts the capture, so a volume set from elsewhere during
  the start hushes the copy until that volume is observed.
- `State::start_hold` takes the pending hushes of all apps, not only of the one it starts. When
  there are any, every tap is applied again, so the copy of another app catches up too. This also
  holds when it finds no session of its own app (`TapError::ProcessesGone`): `State::catch_up`
  applies the other taps and releases the hush before the error is returned.
- A failed read of the sessions keeps the hush, in `State::start_hold` and in `State::refresh`. The
  volumes are unknown then, and a released copy could play too loud.
- A new copy takes over the hush time of older copies that share a process with it, except the
  value "until released" (`u64::MAX`). That one may be held for a process the new copy does not
  have, and `release` would then not reach it.

## Consequences

- A volume change costs a short silence of the copy.
- A hush that was taken stays in `catching_up` until the next `caught_up`. After a failed read the
  copy is silent until a later refresh or tap start reads the sessions. The worker refreshes at the
  latest after 3 s (`POLL`). The owner accepted this limit on 2026-12-29.
- A new path that returns early after a good read must call `State::catch_up`.
- Code in the callbacks must stay free of locks and COM calls.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `windows/audio.rs`: `run`, `Session::new`, `SessionEvents`, `State::apply`,
  `State::start_hold`, `State::refresh`, `State::take_hush`, `State::catch_up`, `State::caught_up`.
- `windows/audio_boost.rs`: `hush`, `hush_pending`, `take_hush`.
- `windows/session_model.rs`: `Hush`, `Hush::new`, `Changed`, `ChangedApps`.
