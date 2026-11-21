# Changelog

## 0.1.0 (unreleased)

First release.

- Handshake with cookie authentication (an empty cookie when none is found) and protocol
  version negotiation, version 32 to 35.
- Unix socket discovery from `$PULSE_SERVER`, `$PULSE_RUNTIME_PATH` and `$XDG_RUNTIME_DIR`.
- Server info; listings of sinks, sources, sink inputs, source outputs and clients; single
  lookups of a sink, source or sink input.
- Volume and mute of sinks, sources and sink inputs by index or name; moving a sink input;
  default sink and source.
- Subscriptions with a typed mask and typed events (facility, kind, index, raw word).
- Record streams, including `direct_on_input`; suspend, move and buffer-change notifications
  update the stream.
- Timed waits (`next_event_timeout`, `RecordStream::read_timeout`) that keep half-received
  packets, and a shutdown handle for Unix sockets.
- `Volume` and `ChannelVolume` helpers for percent, linear gain and uniform volumes.
