# 0022. A boosted Windows app is never heard louder than its gain

- Status: Accepted
- Date: 2026-12-28

## Context

Above 100 %, or with an equalizer, Toolcrab lowers a Windows app to near silence and plays a
captured copy of its sound ("Windows audio" in
[ARCHITECTURE.md](../../ARCHITECTURE.md#gotchas-worth-knowing)). The app and its copy are two
streams, changed by separate calls, and the start of the capture can take a while. A wrong order
lets the user hear both at once, or the app at the wrong volume.

## Decision

- **Stopping: the copy goes silent first.** `State::apply` drops the boost before it writes the
  sessions' own volumes, and `State::end` drops the hold, with its boost, before the sessions come
  back up.
- **Starting: the volumes are written before the capture starts.** Until the capture runs, no
  session waits louder than its gain.
- **The writes before the start leave the channel volumes out.** The app itself is still heard
  then, so its channels keep the balance; only later does the copy play it.
- **A capture thread that did not start in time is not joined.** `Link::start` takes the thread
  handle out of the `Link`, whose drop would join it. The thread is still in its own `START_WAIT`
  and ends after it.
- **A capture that does not play is metered with gain 1.** The sound is captured after the session
  volume, so a gain up to 100 % is already in the samples.
- **A block's gain is worked out for the time it is heard.** That is after the frames already
  queued in the render client, not at the time of the call.

## Consequences

- The start of a boost holds the audio worker, so other volume changes wait for it.
- A new step in `apply` or `end` must keep the order: silence the copy, then raise the app.
- Applying the gain again to samples that only feed the meter would show too low a level.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `windows/audio.rs`: `State::apply`, `State::start_boost`, `State::end`.
- `windows/audio_boost.rs`: `Link::start`, `pump`, `play`, `START_WAIT`.
