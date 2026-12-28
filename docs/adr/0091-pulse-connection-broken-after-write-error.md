# 0091. A PulseAudio connection is broken after any write error

- Status: Accepted
- Date: 2026-12-28

## Context

`pulse-native` writes packets to the PulseAudio socket. When a write fails, a part of the packet
may already be sent or buffered.

## Decision

`Connection::request` marks the connection as broken after every I/O error of a write, even when
the server accepted no byte. A server that does not take a packet is stuck, and a failed flush may
leave buffered bytes behind.

## Consequences

- A caller that gets `Error::Broken` cannot repeat the request on the same connection; it needs a
  new one.

## Code

- `crates/pulse-native/src/connection.rs`: `Connection::request`.
