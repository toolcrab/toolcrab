# 0027. Two undocumented Windows interfaces choose audio devices

- Status: Accepted
- Date: 2026-12-28

## Context

Windows has no public API to set the default audio device or the output device of one app. "Windows
audio" in [ARCHITECTURE.md](../../ARCHITECTURE.md#gotchas-worth-knowing) says when the two
functions are offered and withdrawn. This record keeps what the interfaces are and where the
knowledge comes from.

## Decision

- `IPolicyConfig` sets the default device. It exists since Windows 7; EarTrumpet and SoundSwitch
  use it too. The class id, the interface id and the order of the methods after `IUnknown` are all
  undocumented.
- `IAudioPolicyConfig`, reached through the activation factory of
  `Windows.Media.Internal.AudioPolicyConfig`, sets an app's own output device. It exists since
  Windows 10 1803; EarTrumpet uses it too. It has one interface id for 21H2 and later and
  another for older builds.
- Windows keeps an app's own output device per exe path across runs. So the choice outlives both
  the app and Toolcrab, and Toolcrab must note it and give it back.

## Consequences

- A Windows update can change the ids or the method order. The probe finds a missing class,
  interface or method table, but a changed order under the same interface id cannot be seen and
  may crash the call.
- Whoever adds a method call must take its slot from a known source and check the table up to that
  slot, as `open_policy` does.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `windows/audio.rs`: `POLICY_CONFIG_CLIENT`, `open_policy`, `APP_POLICY_CLASS`,
  `APP_POLICY_21H2`, `APP_POLICY_BEFORE_21H2`, `AppPolicy`.
