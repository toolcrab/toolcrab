# 0008. Linux audio: follow the server's events and give volumes back once

- Status: Accepted
- Date: 2026-12-28

## Context

Per-app volumes on Linux go through a PulseAudio server, often pipewire-pulse. Streams start, move
and end at any time, the subscription can break, and a volume left on a stream must be given back
exactly once: by a tap that covers the app, or by the hub.

## Decision

**Events**

- After each subscription `subscribe_loop` wakes the taps and the watcher before any event
  arrives. Changes between the last read and this subscription would be missed otherwise.
- Every sink-input event wakes the taps, change events too. A change can be a move off a tap's
  output, by a new default device or another mixer.

**Giving back**

- `Hub::wake` reads the streams while it holds the ledger lock. `start` registers the tap's waker
  and its processes under the same lock, before its first read of the streams. So a give-back
  either leaves the processes to the new tap or is done before the tap reads.
- Registering before the first read also means that a stream that starts during it wakes the
  worker.
- The lock order is the ledger, then the wakers.
- A stream moved off the default device goes back to the device that is the default at the
  give-back, as it would have followed the default without Toolcrab. A stream moved off another
  device goes back to that one. The state file keeps which of the two it is; without that, or when
  the default cannot be read or is gone, the stream goes back to the device it was moved off.

**Values and names**

- A device volume is linear in the raw volume, as the snapshot reads it and the system mixers show
  it. It is not converted through loudness or dB.
- A sink is captured through its monitor by name, not by index. pipewire-pulse maps the name to
  the sink's monitor explicitly.

## Consequences

- The ledger lock is held during a call to the server, so a slow server delays new taps.
- Moving the first read of `start` above the registration brings the race back.
- Reading and writing a volume must use the same scale.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `linux/audio/restore.rs`: `give_back`.
- `linux/audio/source.rs`: `PulseAudioSource::set_volume`, `subscribe_loop`.
- `linux/audio/system.rs`: `NativeServer::record`.
- `linux/audio/tap.rs`: `Hub::wake`, `start`.
