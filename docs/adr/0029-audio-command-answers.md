# 0029. What an audio command answers when something fails or goes away

- Status: Accepted
- Date: 2026-12-28

## Context

A command that changes an app's sound does several things: it changes the setting, saves it and
applies it. Each can fail alone. Meanwhile the app can close its stream, the chosen output device
can refuse, or the audio service can be stopped.

## Decision

- A route to a device that was applied but not saved is a success. The route works, and the save
  error is only logged. A route that was not applied is an error that also tells whether it was
  saved.
- When a tap for a chosen device fails, it is tried once more after a wait. Then the route counts
  as failed and the app plays on the default device. A change of the devices clears this.
- When the app's row is gone before the answer, the setting still holds. The command answers with
  the row it found at its start, marked as not playing, and not with an error.
- The saved equalizer presets cannot be changed while the service does not run. The list in
  memory may not be that of the file then, and nothing would save it.

## Consequences

- A route that could not be saved is lost at the next start, and only the log tells why.
- A device that fails twice is not used for that app until the devices or the choice change.
- Every new command that changes presets must call `check_presets` first.

## Code

- `toolcrab_audio/src/service/mod.rs`: `Shared::set_app_output`, `Shared::start_app`,
  `Shared::check_presets`, `Controller::create`, `Controller::forget_failures`,
  `Controller::run` (`Message::Update`).
- `toolcrab_audio/src/lib.rs`: test `a_route_neither_saved_nor_applied_says_so`.
