# 0037. Taps are made from the current setting, and a failed tap restores the last one

- Status: Accepted
- Date: 2026-12-28

## Context

Callers change the settings of apps on their own threads. The controller thread plans the volume
taps from a copy of these settings and then makes them, which takes time. By then the setting can
be another one. The system can also refuse a tap, and the change the user made does not happen.

## Decision

- The gain in a plan is not used. For a gain action the controller applies the current setting
  with the settings lock held. A new tap gets its gain, balance, equalizer and relative flag from
  one read of the current setting, so that they belong together.
- When a tap fails, the app gets back its earlier setting (`previous`). The mixer shows and saves
  what is heard. There are two exceptions where the setting stays: a tap for a chosen device
  ([ADR 0029](0029-audio-command-answers.md)), and a tap that is needed only for the ducking. The
  user changed nothing there, so it is tried again after a wait and shows no error.
- The error of a refusal that undid a change is shown under the settings lock, and `change_app`
  clears an app's error under the same lock. So a later change always clears it, and a change
  never clears the error of the refusal that undid it.
- A re-plan with retries clears the errors of its apps once more on the controller thread. A start
  that ended after the caller cleared them may have shown one again. An error that undid a change
  stays.
- An app that only the master equalizer would need a tap for gets none when it plays to a device
  of its own choice. The tap would move its sound
  ([ARCHITECTURE.md, section 9](../../ARCHITECTURE.md#9-polling-threads-and-state)).

## Consequences

- Code that shows or clears a tap error, or changes a setting, must keep the order of the locks:
  `settings` first, then `previous` or `errors`.
- The user sees the slider go back with an error instead of a value that does not play.
- Such an app plays without the master equalizer.

## Code

- `toolcrab_audio/src/service/mod.rs`: `Shared::change_app`, `Shared::sync_gain`,
  `Shared::forget_overtaken_errors`, `Shared::show_error`, `Controller::run`,
  `Controller::reconcile`, `Controller::create`, `AudioApp::master_left_out`.
