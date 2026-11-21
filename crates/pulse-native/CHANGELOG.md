# Changelog

## 0.1.0 (unreleased)

First release.

- Handshake with cookie authentication and protocol version negotiation, version 32 to 35.
  The cookie field is always 256 bytes: zeros when no cookie is found, the first 256 bytes of
  a longer one; a shorter one counts as none.
- Unix socket discovery: `$PULSE_SERVER` alone when set (`unix:/path`, `/path`, `{machine-id}`
  prefixes; TCP and host entries skipped, `Error::UnsupportedServer` when nothing usable is
  left), otherwise the client config's `default-server`, `$PULSE_RUNTIME_PATH`,
  `$XDG_RUNTIME_DIR` and `/var/run/pulse/native`. The client config's `cookie-file` is a cookie
  candidate. Config and cookie reads are size-capped (`read_limited`, `MAX_CONFIG_LEN`).
- `connect_timeout` / `connect_any_within` bound the socket `connect()` too, on a helper
  thread; `connect` and `connect_any` stay unbounded.
- A failed or timed-out packet write marks the connection broken: that call and every later
  one return `Error::Broken` without touching the stream, so a write timeout is told apart
  from a read timeout.
- Server info; listings of sinks, sources, sink inputs, source outputs and clients; single
  lookups of a sink, source or sink input.
- Volume and mute of sinks, sources and sink inputs by index or name; moving a sink input;
  default sink and source.
- Subscriptions with a typed mask and typed events (facility, kind, index, raw word).
- Record streams, including `direct_on_input`; suspend, move and buffer-change notifications
  update the stream.
- Timed waits (`next_event_timeout`, `RecordStream::read_timeout`) that keep half-received
  packets, and a shutdown handle for Unix sockets.
- Typed `Proplist` getters, among them `security_pid` (`pipewire.sec.pid`) for clients and
  streams that do not set `application.process.id`.
- `Volume` and `ChannelVolume` helpers for percent, linear gain and uniform volumes.
