# 0013. Core Audio: virtual properties, taps and conversions

- Status: Accepted
- Date: 2026-12-28

## Context

The macOS sound code talks to the audio server (HAL) directly. A few of its rules are not visible in
the types and give no error when they are broken.

## Decision

- The balance goes through the `AudioHardwareService*` functions of AudioToolbox. The HAL's own
  `AudioObject*` calls do not know the virtual properties; these wrappers do.
- The private aggregate device of a volume tap is set to the output device's IO buffer size before
  it starts. Started at another size, it would change the device's size and with it every app's
  sound.
- A tap closes on a thread of its own, because waiting for the fade and for the audio server must
  not hold the caller. If no thread can start, the closure is dropped and the parts are closed in
  place.
- `kAudioDevicePropertyVolumeScalarToDecibels` converts the value passed in, in place. The buffer
  must hold the scalar volume before the call.

## Consequences

- A dropped tap is still closing for a moment after `drop` returns.
- When the buffer size cannot be read or set, the tap still starts, with a debug line at most.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `macos/balance.rs`: the extern block of AudioToolbox.
- `macos/tap.rs`: `start`, `MacVolumeTap::drop`, `Parts::drop`.
- `macos/volume.rs`: `device_volume_db`.
