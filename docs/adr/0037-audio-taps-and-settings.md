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
- A start that failed because the audio system did not answer (`TapError::Failed`) is tried again
  after a wait, like gone processes and a missing device, unless the failure says that a retry
  cannot help (`TapError::NoAudioThread`: Toolcrab's own audio thread is not running). That holds
  for the ducking, a chosen device and the level meters too. A missing permission waits for the
  user. On Linux each tap and each level starts a thread of its own, so a thread that the system
  refused is `TapError::Failed`: a later start asks for a new one.
- "No device", "the app's processes are gone" and "this device has no mute, volume or balance
  control" are said only when the system's answer says so. Any other error keeps its code. For a
  control that answer is `kAudioHardwareUnknownPropertyError` or "cannot be set" on macOS, and
  `E_NOINTERFACE` on Windows (and for the balance fewer than two channels). `AudioObjectHasProperty` is not asked before a change, because it
  also says no for a device that is gone. A snapshot has a state of its own for a default device that could
  not be looked up (`DefaultDevice::Failed`), and the rest of the snapshot stays. The service logs
  such a failure once, until the lookup works again or fails in another way. The screen shows such a
  device as unknown, not as none (`CurrentDevice::Unread`). The mute and the volume
  in a snapshot have the same third state (`ControlState::Failed`). It keeps the device's error when
  the device could not be looked up, because then its controls are not known either. When the lookup of one
  process of an app fails, the tap fails too, because it would cover only a part of the app.
  Without a default device a snapshot has its mute as absent too, so a mute button looks at the
  device first: it says "No output" or "No input", and not that the device has no mute control.
- A default device whose lookup failed is looked up again after growing waits (`LookupRetries`: 8
  tries in about two minutes), because the system reports only changes, and a failed lookup is none.
  Each try is a second, short watch, so the running one stays. The number of tries is limited because
  on macOS each watch leaves its listener's sender allocated.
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
  `Controller::reconcile`, `Controller::create`, `AudioApp::master_left_out`,
  `lookup_failure_line`, `LookupRetries`, `control_failure_line`.
- `toolcrab_audio/src/service/volume.rs`: `remedy`, `can_heal`.
- `toolcrab_audio/src/ui/logic.rs`: `CurrentDevice`, `mute_all_button`, `mic_button`.
- `toolcrab_platform/src/audio.rs`: `DefaultDevice`, `ControlState`,
  `DeviceControl::found`.
- `toolcrab_platform/src/macos/audio.rs`: `object_in`, `processes_there`, `control_in`.
- `toolcrab_platform/src/windows/audio.rs`: `named`, `control_in`.
